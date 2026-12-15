//! The owner's decisions a drafting session keeps (#2728). The draft dialog sends every earlier
//! question and answer of the session with each redraft ([`super::Ask::earlier_answers`]), apart
//! from the latest round's ([`super::Ask::answers`]); the prompt gives them as the owner's
//! decisions, and asks the drafter to state each answer in the plan as a `// decision:` line and
//! to keep the lines of the plan it changes ([`section`]). The server keeps no answers between
//! requests: a redraft after the dialog closes carries only the plan, and its `// decision:`
//! lines. A redraft that no longer has one of them gets a problem naming it ([`dropped`]).

use anyhow::{Result, bail};

use super::questions::{self, Answer};
use crate::boundary::wrap;
use crate::plan::Problem;

/// What a plan's line that states one of the owner's decisions starts with.
pub const PREFIX: &str = "// decision:";

/// The most earlier answers a request takes: ten rounds of the questions a draft asks at most.
pub const MAX_EARLIER_ANSWERS: usize = 10 * super::MAX_QUESTIONS;

/// What [`Problem::code`] says of a decision a redraft dropped.
pub const DROPPED: &str = "dropped_decision";

/// Why `earlier` can't be taken, if it can't: too many, an answer without the question it
/// answers, or one too long.
pub(super) fn check(earlier: &[Answer]) -> Result<()> {
    if earlier.len() > MAX_EARLIER_ANSWERS {
        bail!(
            "at most {MAX_EARLIER_ANSWERS} earlier answers go with a draft: start a new draft \
             with the decisions that matter in its goal"
        );
    }
    questions::each(earlier)
}

/// The answered ones of `earlier`, oldest first, as [`questions::answered`] takes them, without
/// those whose question a later one of them, or one of `latest`, answers again.
pub(super) fn earlier(earlier: &[Answer], latest: &[Answer]) -> Vec<Answer> {
    let answered = questions::answered(earlier);
    let same = |a: &Answer, b: &Answer| a.question.trim().eq_ignore_ascii_case(b.question.trim());
    answered
        .iter()
        .enumerate()
        .filter(|(at, one)| {
            !answered[at + 1..].iter().any(|later| same(one, later))
                && !latest.iter().any(|later| same(one, later))
        })
        .map(|(_, one)| one.clone())
        .collect()
}

/// The `// decision:` lines of plan `text`, each trimmed and once: the parser skips comments, so
/// they are read from the text.
pub(super) fn lines(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim) {
        let said = line.strip_prefix(PREFIX).map(str::trim);
        if said.is_some_and(|said| !said.is_empty()) && !out.iter().any(|l| l == line) {
            out.push(line.to_owned());
        }
    }
    out
}

/// The prompt's sections on the owner's decisions: `earlier`, the answers of the session's
/// earlier rounds (see [`earlier`]), as the owner's decisions; then, with any answers (`latest`
/// or `earlier`), that each is written in the plan as a `// decision:` line, and with `previous`,
/// the plan to change, that its `// decision:` lines are kept, naming them. Empty for a first
/// draft without answers.
pub(super) fn section(earlier: &[Answer], latest: &[Answer], previous: Option<&str>) -> String {
    let mut text = String::new();
    if !earlier.is_empty() {
        let lines: Vec<String> = earlier
            .iter()
            .map(|one| {
                format!(
                    "- Question: {}\n  Answer: {}",
                    one.question,
                    one.answer.trim().replace('\n', "\n  ")
                )
            })
            .collect();
        text += &format!(
            "## The owner's earlier answers\n\n\
             Earlier drafts of this plan asked the owner these questions, and the owner \
             answered them: they are the owner's decisions for this plan too. Keep the plan to \
             each of them, in its steps, its claims and its review, over the owner's other \
             decisions and any lesson where they disagree, and don't ask them again.\n\n{}\n\n",
            wrap("owner-earlier-answers", &lines.join("\n"))
        );
    }
    if earlier.is_empty() && latest.is_empty() && previous.is_none() {
        return text;
    }
    text += "## The owner's decisions in the plan\n\n";
    if !earlier.is_empty() || !latest.is_empty() {
        text += &format!(
            "Write each answer the owner gave to your questions, in the sections above, in the \
             plan as a comment line of its own that starts with `{PREFIX}` and says the decision \
             in a few words, such as `{PREFIX} the export covers open orders only`. Put these \
             lines after the `about:` description, before the claims. The plan check skips \
             comments, so they change no step: they keep the owner's decisions with the plan, \
             for every later draft of it.\n\n"
        );
    }
    if let Some(previous) = previous {
        text += &format!(
            "Keep every `{PREFIX}` line of your last plan, below, word for word, and keep the \
             plan's steps, claims and review to each: each is a decision the owner made in an \
             earlier round. Only where the owner asks below to change one, write the changed \
             decision in its place. The owner is told of each `{PREFIX}` line the plan you \
             write no longer has."
        );
        let kept = lines(&super::redacted(previous));
        if !kept.is_empty() {
            text += &format!(
                " Your last plan has these:\n\n{}",
                wrap("decisions in your last plan", &kept.join("\n"))
            );
        }
        text += "\n\n";
    }
    text
}

/// A problem for each `// decision:` line of `previous`, the plan a redraft changes, that
/// `plan`, the redraft, no longer has, compared trimmed. Secrets are redacted from `previous`
/// first, as the drafter read it. Each is a warning, not an error: a note can change a decision
/// on purpose, and the owner runs the plan with the change once they have seen it.
pub(super) fn dropped(previous: &str, plan: &str) -> Vec<Problem> {
    let now = lines(plan);
    lines(&super::redacted(previous))
        .into_iter()
        .filter(|line| !now.contains(line))
        .map(|line| {
            let decision = line[PREFIX.len()..].trim();
            Problem {
                step: None,
                claim: None,
                code: Some(DROPPED),
                error: false,
                info: false,
                details: vec![line.clone()],
                message: format!(
                    "The redraft dropped the owner's decision \"{decision}\" (a `{PREFIX}` line \
                     of the plan it changes): if you didn't change it, check that the plan still \
                     keeps to it and put its line back; if you did, run the plan with the change"
                ),
                fixes: Vec::new(),
            }
        })
        .collect()
}
