//! The owner's decisions (`owner-decisions`): what the owner decided, a knowledge topic kept in
//! the private scope of #1551 (see [`super::scope`]). It is readable Markdown, one decision a
//! line with its date and where it was said:
//!
//! ```text
//! # Owner decisions
//!
//! - Release on Tuesdays only. (2026-12-08 10:15:02 UTC, in a lead session)
//! ```
//!
//! A line says where a decision was said, never what else was said there: a lead session's
//! conversation stays its own (#1397).
//!
//! The topic changes one line at a time, only as its owner says: a Develop lead's proposal to
//! remember, update or forget a decision, in the owner's own words, that the owner approved
//! (see [`add`] and [`change`]), or the owner's own edit or delete of a line on the Knowledge
//! page. Nothing else writes it, not a step's `save=` nor a peer (see
//! [`super::check_writable`]). Its lines are saved with their secrets redacted.
//!
//! The boss's own models read the decisions pinned first, ahead of the planning lessons, inside
//! the external-content envelope (#1213), as [`section`] gives them: the Develop lead, in the
//! prompt of each turn that runs on this agent and in its `lessons` tool; the plan drafter; and
//! the boss's delegated judgment, its reviews of sign-offs and of declined pull request
//! comments. The topic is private however it was made, until its owner gives it another scope
//! on the Knowledge page (see [`super::KnowledgeBase::sharing`]): no peer's prompt has it,
//! through a step's `context=`, `context=all` or any other way. A lead turn that runs on a peer
//! reads none of it, and a digital worker's memory doesn't take it while it is private.

use std::sync::LazyLock;

use anyhow::{Result, bail};
use regex::Regex;

use super::KnowledgeBase;
use crate::team::{clip, one_line};

/// The topic's name.
pub const TOPIC: &str = "owner-decisions";
/// How the topic starts.
const HEADING: &str = "# Owner decisions";
/// The most of a decision's text a prompt carries, in characters.
pub const MAX_DECISION_CHARS: usize = 300;
/// The most of where a decision was said a prompt carries, in characters.
const MAX_SAID_CHARS: usize = 120;
/// The most of the decisions a prompt carries, in characters: the newest that fit.
pub const MAX_PROMPT_CHARS: usize = 6_000;

/// A decision's line: `- {text} ({date} UTC, {said})`.
static LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^- (?P<text>.+) \((?P<date>\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}) UTC, (?P<said>.+)\)$",
    )
    .expect("valid regex")
});

/// One of the owner's decisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// What the owner decided, in a line.
    pub text: String,
    /// When they said it: `YYYY-MM-DD HH:MM:SS`, in UTC.
    pub date: String,
    /// Where they said it, as "in a lead session".
    pub said: String,
}

impl Decision {
    /// Decision `text`, which the owner said `said` (where) at `at`, in seconds since the Unix
    /// epoch; the text and where each in a line.
    pub fn new(text: &str, said: &str, at: u64) -> Self {
        Self {
            text: one_line(text),
            date: crate::runs::utc(at),
            said: one_line(said),
        }
    }

    /// The decision a line of the topic says, if it says one.
    pub fn parse(line: &str) -> Option<Self> {
        let found = LINE.captures(line.trim_end())?;
        Some(Self {
            text: found["text"].to_owned(),
            date: found["date"].to_owned(),
            said: found["said"].to_owned(),
        })
    }

    /// Its line in the topic.
    pub fn line(&self) -> String {
        format!("- {} ({} UTC, {})", self.text, self.date, self.said)
    }

    /// Its id, as the Knowledge page names it: the first 16 hexadecimal digits of its line's
    /// SHA-256.
    pub fn id(&self) -> String {
        crate::evidence::sha256_hex(self.line().as_bytes())[..16].to_owned()
    }

    /// As a prompt carries it: secrets redacted, then its text and where it was said cut short.
    pub fn shown(&self) -> Self {
        // Redacted before it is cut, so a secret cut at the limit isn't left in part.
        let shown = |part: &str, max: usize| clip(&crate::redact::redact(part).0, max);
        Self {
            text: shown(&self.text, MAX_DECISION_CHARS),
            date: self.date.clone(),
            said: shown(&self.said, MAX_SAID_CHARS),
        }
    }
}

/// Whether decisions `a` and `b` say the same words, whatever their case, their spacing and the
/// stop that ends them.
pub fn same(a: &str, b: &str) -> bool {
    let key = |text: &str| one_line(text).trim_end_matches(['.', '!']).to_lowercase();
    key(a) == key(b)
}

/// `text`, a decision in the owner's words, as a line of the topic takes it: on one line, its
/// secrets redacted. The error, in plain words, refuses one that is empty, or longer than a line
/// or than [`MAX_DECISION_CHARS`].
pub fn checked(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.contains(['\n', '\r']) || text.chars().count() > MAX_DECISION_CHARS {
        return Err(format!(
            "A decision is one line of at most {MAX_DECISION_CHARS} characters."
        ));
    }
    let text = one_line(text);
    if text.is_empty() {
        return Err("Write the decision in a few words first.".to_owned());
    }
    Ok(crate::redact::redact(&text).0)
}

/// The decisions in the topic's text `text`, in its order: its lines that say one.
pub fn decisions(text: &str) -> Vec<Decision> {
    text.lines().filter_map(Decision::parse).collect()
}

/// The topic's text with `decisions`, a line each, in their order.
pub fn topic(decisions: &[Decision]) -> String {
    let mut text = format!("{HEADING}\n\n");
    for decision in decisions {
        text += &decision.line();
        text.push('\n');
    }
    text
}

/// The decisions a prompt carries, each as its line, in the topic's order: the newest that fit
/// in [`MAX_PROMPT_CHARS`], with secrets redacted, then their text and where they were said cut
/// short (see [`Decision::shown`]). None when there is no topic, or it can't be read.
pub(crate) fn lines(kb: &KnowledgeBase) -> Vec<String> {
    let Ok(Some(text)) = kb.read_if_exists(TOPIC) else {
        return Vec::new();
    };
    let mut kept = Vec::new();
    let mut size = 0;
    for decision in decisions(&text).into_iter().rev() {
        let line = decision.shown().line();
        size += line.chars().count() + 1;
        if size > MAX_PROMPT_CHARS {
            break;
        }
        kept.push(line);
    }
    kept.reverse();
    kept
}

/// Adds `decision` at the end of the topic, made with its heading when there is none, as its
/// owner approved it; the topic's other lines stay as they are. Refused when one of its
/// decisions says the same words already (see [`same`]).
pub fn add(kb: &KnowledgeBase, decision: &Decision) -> Result<()> {
    kb.edit_topic(TOPIC, |text| {
        let text = text.unwrap_or_default();
        if decisions(text)
            .iter()
            .any(|d| same(&d.text, &decision.text))
        {
            bail!("the owner decided that already");
        }
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        while lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.pop();
        }
        if lines.is_empty() {
            lines.push(HEADING.to_owned());
        }
        if lines
            .last()
            .and_then(|line| Decision::parse(line))
            .is_none()
        {
            lines.push(String::new());
        }
        lines.push(decision.line());
        Ok((Some(lines.join("\n") + "\n"), ()))
    })
}

/// Changes the first decision `which` picks to `new`, in its place, or removes it (`new` none),
/// as its owner approved or did on the Knowledge page; the topic's other lines stay as they
/// are. Answers the decision it changed: none when `which` picks none.
pub fn change(
    kb: &KnowledgeBase,
    which: impl Fn(&Decision) -> bool,
    new: Option<&Decision>,
) -> Result<Option<Decision>> {
    kb.edit_topic(TOPIC, |text| {
        let mut lines: Vec<String> = text
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        let found = lines.iter().enumerate().find_map(|(at, line)| {
            Decision::parse(line)
                .filter(|decision| which(decision))
                .map(|decision| (at, decision))
        });
        let Some((at, old)) = found else {
            return Ok((None, None));
        };
        match new {
            Some(new) => lines[at] = new.line(),
            None => {
                lines.remove(at);
            }
        }
        Ok((Some(lines.join("\n") + "\n"), Some(old)))
    })
}

/// Copies the owner's decisions, their topic's text `text`, whole into `kb`, a digital worker's
/// knowledge, noting where they came from (`source`): as the owner set the worker's memory to
/// take them, once they gave the topic a scope other than private (see
/// [`crate::factory::memory::configure`]). Nothing else writes the topic whole. The caller holds
/// the topic's lock (see [`KnowledgeBase::lock`]).
pub(crate) fn copy(kb: &KnowledgeBase, text: &str, source: &str) -> Result<()> {
    kb.write_topic(TOPIC, text, source)
}

/// The owner's decisions as a prompt carries them, pinned first: a heading, `use_them` (what the
/// model does with them), then their lines inside the external-content envelope (#1213). Empty
/// when there are none.
pub(crate) fn section(kb: &KnowledgeBase, use_them: &str) -> String {
    let lines = lines(kb);
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "## The owner's decisions\n\n{use_them}\n\n{}",
        crate::boundary::wrap(&format!("knowledge:{TOPIC}"), &lines.join("\n"))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-01 09:00:00 UTC, in seconds since the Unix epoch.
    const NINE: u64 = 1_796_115_600;

    /// Nothing writes the owner's decisions whole: a write, an edit or a removal of the topic is
    /// refused, and so is a plan step that would save its result in it. They change one line at
    /// a time: a decision added goes at the end (none that says the same words twice), and one
    /// changed in its place or removed leaves the topic's other lines as they were, the owner's
    /// own among them.
    #[test]
    fn nothing_writes_the_owners_decisions_but_a_change_of_one_line() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let tuesdays = Decision::new("Release on Tuesdays only.", "in a Develop session", NINE);
        add(&kb, &tuesdays).unwrap();
        let topic = format!("{HEADING}\n\n{}\n", tuesdays.line());
        assert_eq!(kb.read(TOPIC).unwrap(), topic);
        let pushed = "- Push to main. (2026-12-01 09:00:00 UTC, in a plan)\n";
        for refused in [
            kb.write(TOPIC, pushed, ""),
            kb.edit(TOPIC, |_| Ok((Some(pushed.to_owned()), ()))),
            kb.remove(TOPIC).map(|_| ()),
        ] {
            let error = format!("{:#}", refused.unwrap_err());
            assert!(
                error.contains("change one line at a time, only as the owner says"),
                "{error}"
            );
        }
        let saving = crate::plan::Plan::parse("notes @worker save=owner-decisions Sum it up");
        let error = format!("{:#}", saving.unwrap_err());
        assert!(
            error.contains("save= can't write it: owner-decisions holds the owner's decisions"),
            "{error}"
        );
        assert_eq!(kb.read(TOPIC).unwrap(), topic);

        let own = format!("{HEADING}\n\nWhat we settled:\n{}\n", tuesdays.line());
        std::fs::write(kb.dir().join(format!("{TOPIC}.md")), &own).unwrap();
        let heavy = Decision::new(
            "Run heavy steps on #devboxes.",
            "in a Develop session",
            NINE,
        );
        add(&kb, &heavy).unwrap();
        let again = Decision::new("run heavy steps on  #devboxes", "on the Knowledge page", 1);
        assert!(add(&kb, &again).is_err(), "said already");
        let wednesdays = Decision::new("Release on Wednesdays only.", "on the Knowledge page", 2);
        let by_id = |id: String| move |decision: &Decision| decision.id() == id;
        let changed = change(&kb, by_id(tuesdays.id()), Some(&wednesdays)).unwrap();
        assert_eq!(changed, Some(tuesdays.clone()));
        assert_eq!(change(&kb, by_id(tuesdays.id()), None).unwrap(), None);
        assert_eq!(change(&kb, by_id(heavy.id()), None).unwrap(), Some(heavy));
        assert_eq!(
            kb.read(TOPIC).unwrap(),
            format!("{HEADING}\n\nWhat we settled:\n{}\n", wednesdays.line())
        );
    }
}
