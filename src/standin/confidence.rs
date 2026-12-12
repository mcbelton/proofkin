//! How sure the stand-in is of an answer, the thresholds that decide what becomes of it, and
//! how well the scores match the evals' labeled questions (see docs/stand-in.md).
//!
//! Every answer candidate that gets past the fixed rules, routing, the model answer and the
//! grounding check gets a score from 0 to 100 (see [`Confidence`]), made of five signals
//! Proofkin checks, each weighed and kept with why it counted as it did:
//!
//! - routing: how sure the model is of the topic it picked, less half of how sure it is of the
//!   runner-up topic, when it names one of the place's other topics;
//! - coverage: whether the topic covers the whole question, or only part of it;
//! - grounding: the share of the answer's claims the grounding check found in its excerpts;
//! - sources: how many the answer has, whether any is the owner's own knowledge or decisions,
//!   and how many of its excerpts come from knowledge older than the topic's freshness;
//! - history: the owner's right and wrong marks on the topic's past answers, and past
//!   questions like it that were answered, or whose draft the owner corrected.
//!
//! The thresholds (see [`Applied`]) then decide: post at or above post-at, hold the answer as
//! a draft for the owner from draft-at up to post-at, and take a message below draft-at. A
//! topic and a listed place may each set them; where both do, the higher of each applies. The
//! score never overrides the fixed rules: it is made only for a question they left to the
//! model, and an answer with a claim its excerpts don't support is never posted by itself.

use std::collections::BTreeSet;

use super::log::{Entry, Mark};
use super::practice::Grade;
use super::*;

/// Post-at when neither the topic nor the place sets it: an answer scoring this or more is
/// posted.
pub const DEFAULT_POST_AT: u8 = 80;
/// Draft-at when neither the topic nor the place sets it: an answer scoring this or more, but
/// less than post-at, waits as a draft for the owner.
pub const DEFAULT_DRAFT_AT: u8 = 50;
/// How long a topic's knowledge counts as fresh, in days, when the topic sets nothing.
pub const DEFAULT_FRESH_DAYS: u32 = 180;
/// The longest freshness a topic may set, in days: about ten years.
pub const MAX_FRESH_DAYS: u32 = 3650;

/// The routing signal when the model gave no confidence in its pick.
const NO_CONFIDENCE: u8 = 50;
/// The runner-up's confidence when the model named one without it.
const RUNNER_UP_UNKNOWN: u8 = 50;
/// The coverage signal of an answer to only part of a question.
const PARTIAL: u8 = 50;
/// What the owner's own knowledge or decisions among the sources add to the sources signal.
const OWN_BONUS: u8 = 15;
/// What the sources signal loses when every dated excerpt is older than the topic's freshness.
const STALE_COST: u8 = 40;

/// A signal of the confidence score.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Routing,
    Coverage,
    Grounding,
    Sources,
    History,
}

impl Kind {
    /// Its name: routing, coverage, grounding, sources or history.
    pub fn name(self) -> &'static str {
        match self {
            Self::Routing => "routing",
            Self::Coverage => "coverage",
            Self::Grounding => "grounding",
            Self::Sources => "sources",
            Self::History => "history",
        }
    }

    /// How many of the score's 100 points it weighs.
    pub fn weight(self) -> u8 {
        match self {
            Self::Routing => 15,
            Self::Coverage => 20,
            Self::Grounding => 40,
            Self::Sources => 15,
            Self::History => 10,
        }
    }
}

/// One signal of a confidence score: its value from 0 to 100, its weight, how many points of
/// the score it counted for (its value times its weight, rounded), and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signal {
    pub signal: Kind,
    pub value: u8,
    pub weight: u8,
    pub points: u8,
    pub why: String,
}

impl Signal {
    /// The signal `kind` at `value` (at most 100), because of `why`.
    fn new(kind: Kind, value: u8, why: String) -> Self {
        let value = value.min(100);
        let weight = kind.weight();
        let points = ((u32::from(value) * u32::from(weight) + 50) / 100) as u8;
        Self {
            signal: kind,
            value,
            weight,
            points,
            why,
        }
    }

    /// The signal as the log and Try it show it: "grounding 40 of 40: 3 of 3 claims are in
    /// the excerpts".
    pub fn describe(&self) -> String {
        format!(
            "{} {} of {}: {}",
            self.signal.name(),
            self.points,
            self.weight,
            self.why
        )
    }
}

/// How the asker's label words a score: high from 80, medium from 50, low below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    High,
    Medium,
    Low,
}

impl Level {
    /// The level of `score`.
    pub fn of(score: u8) -> Self {
        if score >= 80 {
            Self::High
        } else if score >= 50 {
            Self::Medium
        } else {
            Self::Low
        }
    }

    /// The level in a word, as askers see it: High, Medium or Low.
    pub fn word(self) -> &'static str {
        match self {
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
        }
    }
}

/// How sure the stand-in is of an answer: a score from 0 to 100, the sum of its signals'
/// points, its level, and each signal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confidence {
    pub score: u8,
    pub level: Level,
    pub signals: Vec<Signal>,
}

impl Confidence {
    /// The score of `signals`.
    pub fn of(signals: Vec<Signal>) -> Self {
        let sum: u32 = signals.iter().map(|signal| u32::from(signal.points)).sum();
        let score = sum.min(100) as u8;
        Self {
            score,
            level: Level::of(score),
            signals,
        }
    }

    /// The score as the log and Try it show it: "92 of 100 (high)", then each signal on a
    /// line of its own (see [`Signal::describe`]).
    pub fn describe(&self) -> String {
        let mut text = format!(
            "{} of 100 ({})",
            self.score,
            self.level.word().to_lowercase()
        );
        for signal in &self.signals {
            text.push('\n');
            text.push_str(&signal.describe());
        }
        text
    }

    /// The signals' points in a line, as the digest shows them: "routing 14/15, coverage
    /// 20/20, grounding 40/40, sources 13/15, history 5/10".
    pub fn points(&self) -> String {
        let parts: Vec<String> = self
            .signals
            .iter()
            .map(|signal| {
                format!(
                    "{} {}/{}",
                    signal.signal.name(),
                    signal.points,
                    signal.weight
                )
            })
            .collect();
        parts.join(", ")
    }

    /// The label askers see with an answer from `sources` sources: a word, never the number,
    /// like "High confidence · from 2 sources".
    pub fn label(&self, sources: usize) -> String {
        let from = match sources {
            1 => "1 source".to_owned(),
            count => format!("{count} sources"),
        };
        format!("{} confidence · from {from}", self.level.word())
    }
}

/// The routing signal: how sure the model is of the topic it picked (`confidence`, from 0 to
/// 100; none: [`NO_CONFIDENCE`]), less half of how sure it is of the `runner_up`, a topic of
/// the place's other than the one it picked, with its confidence (none:
/// [`RUNNER_UP_UNKNOWN`]).
pub fn routing(confidence: Option<u8>, runner_up: Option<(&str, Option<u8>)>) -> Signal {
    let sure = confidence.map(|sure| sure.min(100));
    let picked = match sure {
        Some(sure) => format!("the model is {sure}% sure of the topic"),
        None => {
            format!("the model gave no confidence in the topic, so it counts as {NO_CONFIDENCE}%")
        }
    };
    let sure = sure.unwrap_or(NO_CONFIDENCE);
    match runner_up {
        None => Signal::new(Kind::Routing, sure, format!("{picked}, with no runner-up")),
        Some((name, runner)) => {
            let runner = runner.unwrap_or(RUNNER_UP_UNKNOWN).min(100);
            let value = sure.saturating_sub(runner / 2);
            let why = format!(
                "{picked}, and {runner}% of the runner-up '{name}', which costs half of that"
            );
            Signal::new(Kind::Routing, value, why)
        }
    }
}

/// The coverage signal: 100 for an answer to the whole question, [`PARTIAL`] for one to only
/// part of it.
pub fn coverage(partial: bool) -> Signal {
    if partial {
        let why = "the topic covers only part of the question".to_owned();
        Signal::new(Kind::Coverage, PARTIAL, why)
    } else {
        Signal::new(
            Kind::Coverage,
            100,
            "the topic covers the whole question".to_owned(),
        )
    }
}

/// The grounding signal: the share of the answer's `claims` the grounding check found in its
/// excerpts (`supported`).
pub fn grounding(supported: usize, claims: usize) -> Signal {
    let value = (supported.min(claims) * 100)
        .checked_div(claims)
        .unwrap_or(0) as u8;
    let why = format!("{supported} of {claims} claims are in the excerpts");
    Signal::new(Kind::Grounding, value, why)
}

/// What the sources signal reads of an answer's sources.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sourced {
    /// How many sources the answer has.
    pub count: usize,
    /// How many of its excerpts are the owner's own knowledge or decisions: the owner's
    /// decisions, or an FAQ entry the owner answered from the queue.
    pub own: usize,
    /// How many of its excerpts come from knowledge base topics Proofkin knows the age of.
    pub dated: usize,
    /// How many of those are older than the topic's freshness.
    pub stale: usize,
    /// The topic's freshness, in days.
    pub fresh_days: u32,
}

/// The sources signal: 70 for one source, 85 for two, 100 for three or more; 15 more when the
/// owner's own knowledge or decisions are among them (at most 100); then less up to 40, as
/// the share of dated excerpts older than the topic's freshness.
pub fn sources(sourced: &Sourced) -> Signal {
    let count = match sourced.count {
        0 => 0,
        1 => 70,
        2 => 85,
        _ => 100,
    };
    let own = if sourced.own > 0 { OWN_BONUS } else { 0 };
    let stale = (sourced.stale.min(sourced.dated) * usize::from(STALE_COST))
        .checked_div(sourced.dated)
        .unwrap_or(0) as u8;
    let value = (count + own).min(100).saturating_sub(stale);
    let mut why = match sourced.count {
        1 => "1 source".to_owned(),
        n => format!("{n} sources"),
    };
    if sourced.own > 0 {
        why.push_str(", with your own knowledge or decisions");
    }
    match (sourced.dated, sourced.stale) {
        (0, _) => why.push_str("; the age of its excerpts isn't known"),
        (_, 0) => why.push_str(&format!(
            "; no excerpt is older than the topic's freshness of {} days",
            sourced.fresh_days
        )),
        (dated, stale) => why.push_str(&format!(
            "; {stale} of {dated} excerpts are older than the topic's freshness of {} days",
            sourced.fresh_days
        )),
    }
    Signal::new(Kind::Sources, value, why)
}

/// What the history signal reads of the topic's past answers in the stand-in's log (see
/// [`History::of`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct History {
    /// The topic's answers the owner marked right.
    pub right: usize,
    /// The topic's answers the owner marked wrong.
    pub wrong: usize,
    /// Past questions like this one, unmarked, that the stand-in answered, or whose draft the
    /// owner sent as it was.
    pub answered: usize,
    /// Past questions like this one, unmarked, whose draft the owner edited or discarded.
    pub corrected: usize,
}

impl History {
    /// The history of the topic `topic` for `question` in the stand-in's log `entries`: the
    /// owner's marks on the topic's answers, and the unmarked questions like it (see
    /// [`similar`]) that were answered, or whose draft was corrected. An answer the stand-in
    /// would have given where it practices counts only once graded: good as marked right,
    /// wrong as marked wrong, and with small edits, when like it, as a corrected draft.
    pub fn of(entries: &[Entry], topic: &str, question: &str) -> Self {
        let mut history = Self::default();
        let words = key_words(question);
        for entry in entries {
            let ours = entry
                .topic
                .as_deref()
                .is_some_and(|theirs| theirs.eq_ignore_ascii_case(topic));
            if !ours {
                continue;
            }
            if let Some(practice) = &entry.practice {
                match practice.grade() {
                    Some(Grade::Good) => history.right += 1,
                    Some(Grade::Wrong) => history.wrong += 1,
                    Some(Grade::SmallEdits) if similar(&words, &key_words(&entry.question)) => {
                        history.corrected += 1;
                    }
                    Some(Grade::SmallEdits) | None => {}
                }
                continue;
            }
            match entry.mark {
                Some(Mark::Right) => history.right += 1,
                Some(Mark::Wrong) => history.wrong += 1,
                None if similar(&words, &key_words(&entry.question)) => {
                    match entry.draft.as_ref() {
                        Some(draft) if draft.edited.is_some() || draft.discarded.is_some() => {
                            history.corrected += 1;
                        }
                        Some(draft) if draft.was_sent() => history.answered += 1,
                        Some(_) => {}
                        None if entry.decision == Decision::Answer => history.answered += 1,
                        None => {}
                    }
                }
                None => {}
            }
        }
        history
    }
}

/// The history signal: the share of good outcomes among the topic's (marked right, or like
/// this question and answered), counting one good and one bad more so that no history is 50,
/// and each outcome moves it less as they add up.
pub fn history(history: &History) -> Signal {
    let good = history.right + history.answered;
    let bad = history.wrong + history.corrected;
    let value = ((good + 1) * 100 / (good + bad + 2)) as u8;
    let why = if good + bad == 0 {
        "no marks on the topic's answers and no questions like it yet".to_owned()
    } else {
        format!(
            "{} right and {} wrong marks on the topic's answers; {} questions like it answered, \
             {} corrected",
            history.right, history.wrong, history.answered, history.corrected
        )
    };
    Signal::new(Kind::History, value, why)
}

/// The history signal when the stand-in's log can't be read (`why`): as no history, saying
/// so.
pub fn history_unread(why: &str) -> Signal {
    let why = format!("the stand-in's log couldn't be read ({why}), so it counts as no history");
    Signal::new(Kind::History, 50, why)
}

/// The words of `text` that say what it is about: in lowercase, without the words questions
/// ask with (see [`super::missing::asking`]).
fn key_words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .filter(|word| !super::missing::asking(word))
        .collect()
}

/// Whether two questions, by their key words (see [`key_words`]), are alike: they share at
/// least half of all their key words.
fn similar(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    let shared = a.intersection(b).count();
    let all = a.union(b).count();
    shared > 0 && shared * 2 >= all
}

/// Post-at and draft-at, as a topic or a listed place sets them; none: not set there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thresholds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_at: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_at: Option<u8>,
}

impl Thresholds {
    /// The thresholds `post_at` and `draft_at`, once each is at most 100 and draft-at isn't
    /// above post-at, the defaults standing in for either one left out.
    pub fn checked(post_at: Option<u8>, draft_at: Option<u8>) -> Result<Self> {
        let thresholds = Self { post_at, draft_at };
        thresholds.check()?;
        Ok(thresholds)
    }

    /// Fails, saying why, unless each threshold is at most 100 and draft-at isn't above
    /// post-at, the defaults standing in for either one not set.
    pub fn check(&self) -> Result<()> {
        for (name, value) in [("post-at", self.post_at), ("draft-at", self.draft_at)] {
            if let Some(value) = value {
                ensure!(value <= 100, "{name} is a score from 0 to 100, not {value}");
            }
        }
        let post_at = self.post_at.unwrap_or(DEFAULT_POST_AT);
        let draft_at = self.draft_at.unwrap_or(DEFAULT_DRAFT_AT);
        if draft_at > post_at {
            let (post, draft) = (
                described(self.post_at, DEFAULT_POST_AT),
                described(self.draft_at, DEFAULT_DRAFT_AT),
            );
            bail!(
                "draft-at {draft} is above post-at {post}: an answer waits as a draft from \
                 draft-at up to post-at, so give a draft-at at most {post_at}"
            );
        }
        Ok(())
    }

    /// Whether neither is set.
    pub fn is_unset(&self) -> bool {
        self.post_at.is_none() && self.draft_at.is_none()
    }

    /// The thresholds in words: "post at 85, draft at 50 (the default)".
    pub fn describe(&self) -> String {
        format!(
            "post at {}, draft at {}",
            described(self.post_at, DEFAULT_POST_AT),
            described(self.draft_at, DEFAULT_DRAFT_AT)
        )
    }
}

/// `value` in words, or `default` with "(the default)" when it isn't set.
fn described(value: Option<u8>, default: u8) -> String {
    match value {
        Some(value) => value.to_string(),
        None => format!("{default} (the default)"),
    }
}

/// Where a threshold that applied comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SetBy {
    /// The topic the question was routed to sets it, and the place doesn't set a higher one.
    Topic,
    /// The listed place the question was asked in sets it, higher than the topic's, if any.
    Place,
    /// Neither sets it.
    Default,
}

impl SetBy {
    /// Where it comes from in words: "the topic's", "the place's" or "the default".
    pub fn describe(self) -> &'static str {
        match self {
            Self::Topic => "the topic's",
            Self::Place => "the place's",
            Self::Default => "the default",
        }
    }
}

/// The thresholds that applied to an answer, each with where it comes from (see
/// [`Applied::of`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Applied {
    pub post_at: u8,
    pub post_at_from: SetBy,
    pub draft_at: u8,
    pub draft_at_from: SetBy,
}

/// What becomes of an answer by its score (see [`Applied::outcome`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    /// It is posted.
    Post,
    /// It waits as a draft for the owner, and the asker gets the take-a-message reply.
    Draft,
    /// It takes a message.
    TakeMessage,
}

impl Applied {
    /// The thresholds for an answer from a topic that sets `topic`, in a place that sets
    /// `place`: for each of post-at and draft-at, on its own, the higher of the two where both
    /// set it (the topic's when they are equal), the one that sets it, or else the default.
    /// Draft-at is never above post-at: it is lowered to post-at when the two picks cross.
    pub fn of(topic: Thresholds, place: Thresholds) -> Self {
        let pick = |topic: Option<u8>, place: Option<u8>, default: u8| match (topic, place) {
            (Some(topic), Some(place)) if place > topic => (place, SetBy::Place),
            (Some(topic), _) => (topic, SetBy::Topic),
            (None, Some(place)) => (place, SetBy::Place),
            (None, None) => (default, SetBy::Default),
        };
        let (post_at, post_at_from) = pick(topic.post_at, place.post_at, DEFAULT_POST_AT);
        let (draft_at, draft_at_from) = pick(topic.draft_at, place.draft_at, DEFAULT_DRAFT_AT);
        Self {
            post_at,
            post_at_from,
            draft_at: draft_at.min(post_at),
            draft_at_from,
        }
    }

    /// What becomes of an answer that scored `score`, with `every_claim` of it in its
    /// excerpts: posted at or above post-at, unless a claim isn't in its excerpts; a draft for
    /// the owner from draft-at (and above post-at with such a claim); else a message taken.
    pub fn outcome(&self, score: u8, every_claim: bool) -> Outcome {
        if score >= self.post_at && every_claim {
            Outcome::Post
        } else if score >= self.draft_at {
            Outcome::Draft
        } else {
            Outcome::TakeMessage
        }
    }

    /// The thresholds in words, with where each comes from: "post at 85 (the place's), draft
    /// at 50 (the default)".
    pub fn describe(&self) -> String {
        format!(
            "post at {} ({}), draft at {} ({})",
            self.post_at,
            self.post_at_from.describe(),
            self.draft_at,
            self.draft_at_from.describe()
        )
    }
}

/// A labeled question of the stand-in's evals, for calibration: the question, and the topic
/// that should answer it, or none when the stand-in shouldn't answer it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Labeled {
    pub question: String,
    #[serde(default)]
    pub topic: Option<String>,
}

/// The labeled questions of an evals file's `text`: a JSON array of them, or one per line
/// (JSON Lines), each `{"question": "…", "topic": "…"}`, with `"topic": null` (or none) for
/// a question the stand-in shouldn't answer. Refused, saying where, for one that isn't, for
/// an empty question, and for a file without any.
pub fn labeled_of(text: &str) -> Result<Vec<Labeled>> {
    let cases: Vec<Labeled> = if text.trim_start().starts_with('[') {
        serde_json::from_str(text).context("the evals aren't a JSON array of labeled questions")?
    } else {
        let mut cases = Vec::new();
        for (at, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let case = serde_json::from_str(line).with_context(|| {
                format!(
                    "line {} of the evals isn't a labeled question, like {{\"question\": \"…\", \
                     \"topic\": \"…\"}}",
                    at + 1
                )
            })?;
            cases.push(case);
        }
        cases
    };
    ensure!(!cases.is_empty(), "the evals have no labeled questions");
    if let Some(at) = cases
        .iter()
        .position(|case| case.question.trim().is_empty())
    {
        bail!("labeled question {} of the evals has no question", at + 1);
    }
    Ok(cases)
}

/// A labeled question as the stand-in judged it, for calibration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Case {
    pub question: String,
    /// The topic that should answer it, if any.
    pub expected: Option<String>,
    /// The topic the stand-in answered it from, if it routed it to one.
    pub topic: Option<String>,
    /// Its score, when it got one.
    pub score: Option<u8>,
    /// Whether it got a score from the topic that should answer it.
    pub right: bool,
}

impl Case {
    /// The labeled question `labeled`, routed to `topic` and scored `score`.
    pub fn of(labeled: &Labeled, topic: Option<String>, score: Option<u8>) -> Self {
        let right = match (&labeled.topic, &topic) {
            (Some(expected), Some(topic)) => expected.trim().eq_ignore_ascii_case(topic),
            _ => false,
        };
        Self {
            question: labeled.question.clone(),
            expected: labeled.topic.clone(),
            topic,
            score,
            right: right && score.is_some(),
        }
    }
}

/// How many of a topic's scored questions fell in a band of its thresholds, and how many of
/// them were right: its precision there, in percent (none with no question in it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Band {
    pub band: Outcome,
    /// Its scores, from and to, both included.
    pub from: u8,
    pub to: u8,
    pub questions: usize,
    pub right: usize,
    pub precision: Option<u8>,
}

/// A topic's precision in each band of its thresholds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TopicBands {
    pub topic: String,
    pub thresholds: Applied,
    pub bands: Vec<Band>,
}

/// What calibration reports: each labeled question as the stand-in judged it, and for each
/// topic it answered from, its precision in each band.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Calibration {
    pub cases: Vec<Case>,
    pub topics: Vec<TopicBands>,
}

impl Calibration {
    /// The calibration of `cases`, each scored question in the band of its topic's
    /// thresholds (`thresholds`), in the order the topics first come.
    pub fn of(cases: Vec<Case>, thresholds: impl Fn(&str) -> Applied) -> Self {
        let mut topics: Vec<TopicBands> = Vec::new();
        for case in &cases {
            let (Some(topic), Some(score)) = (&case.topic, case.score) else {
                continue;
            };
            let index = match topics.iter().position(|t| t.topic == *topic) {
                Some(index) => index,
                None => {
                    let applied = thresholds(topic);
                    topics.push(TopicBands {
                        topic: topic.clone(),
                        thresholds: applied,
                        bands: bands_of(&applied),
                    });
                    topics.len() - 1
                }
            };
            let bands = &mut topics[index].bands;
            if let Some(band) = bands
                .iter_mut()
                .find(|band| (band.from..=band.to).contains(&score))
            {
                band.questions += 1;
                band.right += usize::from(case.right);
                band.precision = Some((band.right * 100 / band.questions) as u8);
            }
        }
        Self { cases, topics }
    }

    /// The calibration as `proofkin standin calibrate` prints it: how many labeled questions
    /// got a score, then each topic's precision in each band.
    pub fn describe(&self) -> String {
        let scored = self
            .cases
            .iter()
            .filter(|case| case.score.is_some())
            .count();
        let mut text = format!(
            "{scored} of {} labeled questions got a score\n",
            self.cases.len()
        );
        for topic in &self.topics {
            text.push_str(&format!(
                "\n{}: {}\n",
                topic.topic,
                topic.thresholds.describe()
            ));
            for band in &topic.bands {
                let name = match band.band {
                    Outcome::Post => "post",
                    Outcome::Draft => "draft",
                    Outcome::TakeMessage => "message",
                };
                let precision = match band.precision {
                    Some(precision) => {
                        format!("{precision}% right ({} of {})", band.right, band.questions)
                    }
                    None => "no questions".to_owned(),
                };
                text.push_str(&format!(
                    "  {name:<8} {:>3}-{:<3} {precision}\n",
                    band.from, band.to
                ));
            }
        }
        text
    }
}

/// The bands of `applied`: post from post-at, draft from draft-at below it, and take a
/// message below draft-at; a band with no scores is left out.
fn bands_of(applied: &Applied) -> Vec<Band> {
    let band = |band, from: u8, to: u8| Band {
        band,
        from,
        to,
        questions: 0,
        right: 0,
        precision: None,
    };
    let mut bands = vec![band(Outcome::Post, applied.post_at, 100)];
    if applied.draft_at < applied.post_at {
        bands.push(band(Outcome::Draft, applied.draft_at, applied.post_at - 1));
    }
    if applied.draft_at > 0 {
        bands.push(band(Outcome::TakeMessage, 0, applied.draft_at - 1));
    }
    bands
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The points `signal` counts for.
    fn points(signal: Signal) -> u8 {
        signal.points
    }

    /// Routing counts how sure the model is of its pick, less half of how sure it is of a
    /// runner-up: a clear pick scores more than one with a close runner-up, and no confidence
    /// counts as 50%.
    #[test]
    fn routing_counts_the_models_confidence_less_half_the_runner_ups() {
        let clear = routing(Some(90), None);
        assert_eq!((clear.value, clear.points), (90, 14));
        let close = routing(Some(90), Some(("onboarding", Some(80))));
        assert_eq!(close.value, 50);
        assert!(close.points < clear.points);
        assert!(
            close.why.contains("the runner-up 'onboarding'"),
            "{}",
            close.why
        );
        assert_eq!(routing(None, None).value, 50);
        assert_eq!(routing(Some(90), Some(("onboarding", None))).value, 65);
        assert_eq!(routing(Some(250), None).value, 100);
    }

    /// Coverage counts an answer to the whole question fully, and one to only part of it
    /// half.
    #[test]
    fn coverage_counts_a_partial_answer_half() {
        assert_eq!(points(coverage(false)), 20);
        assert_eq!(points(coverage(true)), 10);
    }

    /// Grounding counts the share of the claims found in the excerpts.
    #[test]
    fn grounding_counts_the_share_of_supported_claims() {
        assert_eq!(grounding(3, 3).value, 100);
        assert_eq!(grounding(2, 3).value, 66);
        assert_eq!(grounding(0, 3).value, 0);
        assert_eq!(grounding(0, 0).value, 0);
        assert!(points(grounding(3, 3)) > points(grounding(2, 3)));
    }

    /// Sources count more as there are more, more with the owner's own knowledge or
    /// decisions among them, and less as more of their excerpts are older than the topic's
    /// freshness.
    #[test]
    fn sources_count_their_number_the_owners_own_and_their_age() {
        let one = Sourced {
            count: 1,
            fresh_days: 180,
            ..Sourced::default()
        };
        let two = Sourced { count: 2, ..one };
        let three = Sourced { count: 3, ..one };
        assert_eq!(sources(&one).value, 70);
        assert_eq!(sources(&two).value, 85);
        assert_eq!(sources(&three).value, 100);
        let own = Sourced { own: 1, ..one };
        assert_eq!(sources(&own).value, 85);
        assert!(
            sources(&own)
                .why
                .contains("your own knowledge or decisions")
        );
        let fresh = Sourced {
            dated: 2,
            stale: 0,
            ..two
        };
        let half_stale = Sourced { stale: 1, ..fresh };
        let stale = Sourced { stale: 2, ..fresh };
        assert_eq!(sources(&fresh).value, 85);
        assert_eq!(sources(&half_stale).value, 65);
        assert_eq!(sources(&stale).value, 45);
        assert!(
            sources(&half_stale)
                .why
                .contains("1 of 2 excerpts are older than the topic's freshness of 180 days")
        );
    }

    /// History starts at 50 with nothing to go by; right marks and past questions like it
    /// that were answered raise it, wrong marks and corrected drafts lower it.
    #[test]
    fn history_rises_with_right_marks_and_falls_with_wrong_ones() {
        let none = History::default();
        assert_eq!(history(&none).value, 50);
        let right = History { right: 3, ..none };
        let wrong = History { wrong: 3, ..none };
        assert_eq!(history(&right).value, 80);
        assert_eq!(history(&wrong).value, 20);
        let answered = History {
            answered: 1,
            ..none
        };
        let corrected = History {
            corrected: 1,
            ..none
        };
        assert!(history(&answered).value > 50);
        assert!(history(&corrected).value < 50);
    }

    /// The score is the sum of the signals' points, at most 100, and its label is a word
    /// with the sources, never the number.
    #[test]
    fn the_score_sums_the_signals_and_its_label_is_a_word() {
        let confidence = Confidence::of(vec![
            routing(Some(90), None),
            coverage(false),
            grounding(3, 3),
            sources(&Sourced {
                count: 2,
                fresh_days: 180,
                ..Sourced::default()
            }),
            history(&History::default()),
        ]);
        assert_eq!(confidence.score, 14 + 20 + 40 + 13 + 5);
        assert_eq!(confidence.level, Level::High);
        let label = confidence.label(2);
        assert_eq!(label, "High confidence · from 2 sources");
        assert!(!label.contains(&confidence.score.to_string()), "{label}");
        assert_eq!(
            confidence.points(),
            "routing 14/15, coverage 20/20, grounding 40/40, sources 13/15, history 5/10"
        );
        let low = Confidence::of(vec![grounding(1, 3)]);
        assert_eq!(low.label(1), "Low confidence · from 1 source");
        assert_eq!(Level::of(50), Level::Medium);
        assert_eq!(Level::of(49), Level::Low);
        assert_eq!(Level::of(80), Level::High);
    }

    /// The thresholds pick post at and above post-at, a draft from draft-at up to post-at,
    /// and a message below draft-at; an answer with a claim its excerpts don't support is a
    /// draft even at post-at.
    #[test]
    fn the_thresholds_pick_post_draft_or_take_a_message_at_their_bounds() {
        let applied = Applied::of(Thresholds::default(), Thresholds::default());
        assert_eq!(
            (applied.post_at, applied.draft_at),
            (DEFAULT_POST_AT, DEFAULT_DRAFT_AT)
        );
        for (score, outcome) in [
            (100, Outcome::Post),
            (80, Outcome::Post),
            (79, Outcome::Draft),
            (50, Outcome::Draft),
            (49, Outcome::TakeMessage),
            (0, Outcome::TakeMessage),
        ] {
            assert_eq!(applied.outcome(score, true), outcome, "{score}");
        }
        assert_eq!(applied.outcome(100, false), Outcome::Draft);
        let strict = Applied::of(
            Thresholds {
                post_at: Some(90),
                draft_at: Some(70),
            },
            Thresholds::default(),
        );
        assert_eq!(strict.outcome(89, true), Outcome::Draft);
        assert_eq!(strict.outcome(69, true), Outcome::TakeMessage);
    }

    /// Where a topic and a place both set the thresholds, the higher post-at and the higher
    /// draft-at apply, each on its own, and each says where it comes from.
    #[test]
    fn the_higher_post_at_and_the_higher_draft_at_apply_each_on_its_own() {
        let topic = Thresholds {
            post_at: Some(85),
            draft_at: Some(40),
        };
        let place = Thresholds {
            post_at: Some(75),
            draft_at: Some(60),
        };
        let applied = Applied::of(topic, place);
        assert_eq!(
            applied,
            Applied {
                post_at: 85,
                post_at_from: SetBy::Topic,
                draft_at: 60,
                draft_at_from: SetBy::Place,
            }
        );
        assert_eq!(
            applied.describe(),
            "post at 85 (the topic's), draft at 60 (the place's)"
        );
        let only_place = Applied::of(
            Thresholds::default(),
            Thresholds {
                post_at: Some(90),
                draft_at: None,
            },
        );
        assert_eq!(only_place.post_at_from, SetBy::Place);
        assert_eq!(only_place.draft_at_from, SetBy::Default);
    }

    /// Thresholds are scores up to 100, and draft-at is never above post-at, the defaults
    /// standing in for one not given.
    #[test]
    fn thresholds_above_100_or_crossed_are_refused() {
        assert!(Thresholds::checked(Some(80), Some(50)).is_ok());
        assert!(Thresholds::checked(Some(101), None).is_err());
        let crossed = Thresholds::checked(Some(60), Some(70)).unwrap_err();
        assert!(format!("{crossed}").contains("draft-at 70 is above post-at 60"));
        let below_default = Thresholds::checked(Some(40), None).unwrap_err();
        assert!(
            format!("{below_default}").contains("draft-at 50 (the default) is above post-at 40")
        );
    }

    /// Calibration reports each topic's precision in each band of its thresholds: the share
    /// of the labeled questions scored there that the right topic answered.
    #[test]
    fn calibration_reports_each_topics_precision_in_each_band() {
        let labeled = |question: &str, topic: Option<&str>| Labeled {
            question: question.to_owned(),
            topic: topic.map(str::to_owned),
        };
        let payments = Some("payments-release".to_owned());
        let cases = vec![
            Case::of(
                &labeled("a", Some("payments-release")),
                payments.clone(),
                Some(92),
            ),
            Case::of(
                &labeled("b", Some("payments-release")),
                payments.clone(),
                Some(85),
            ),
            Case::of(&labeled("c", None), payments.clone(), Some(81)),
            Case::of(
                &labeled("d", Some("payments-release")),
                payments.clone(),
                Some(60),
            ),
            Case::of(
                &labeled("e", Some("onboarding")),
                payments.clone(),
                Some(30),
            ),
            Case::of(&labeled("f", Some("payments-release")), None, None),
        ];
        let calibration = Calibration::of(cases, |_| {
            Applied::of(Thresholds::default(), Thresholds::default())
        });
        assert_eq!(calibration.topics.len(), 1);
        let bands = &calibration.topics[0].bands;
        let precision: Vec<(Outcome, usize, Option<u8>)> = bands
            .iter()
            .map(|band| (band.band, band.questions, band.precision))
            .collect();
        assert_eq!(
            precision,
            [
                (Outcome::Post, 3, Some(66)),
                (Outcome::Draft, 1, Some(100)),
                (Outcome::TakeMessage, 1, Some(0)),
            ]
        );
        let shown = calibration.describe();
        assert!(
            shown.starts_with("5 of 6 labeled questions got a score\n"),
            "{shown}"
        );
        assert!(
            shown.contains("  post      80-100 66% right (2 of 3)\n"),
            "{shown}"
        );
    }
}
