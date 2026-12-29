//! What a draft asks the owner, and what the owner answers (#2277). The model asks what none of
//! the goal, the issue and the owner's decisions settles in a block of its own after the plan's
//! ([`ANSWER`], read by [`split`]), never in the plan's text, and the draft returns the questions
//! beside the plan ([`super::Drafted::questions`]). The owner's answers come back with the request
//! for the next draft ([`Answer`]), whose prompt gives them as the owner's decisions
//! ([`section`]).

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::boundary::wrap;
use crate::team::{clip, one_line};

/// The most questions a draft returns.
pub const MAX_QUESTIONS: usize = 10;
/// The longest question a draft returns, in characters.
pub const MAX_QUESTION: usize = 500;
/// The most answers a request takes.
pub const MAX_ANSWERS: usize = 20;
/// The longest question an answer may quote, in characters.
const MAX_ASKED: usize = 1_000;

/// The owner's answer to a question an earlier draft asked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    /// The question, as the draft asked it.
    #[serde(default)]
    pub question: String,
    /// What the owner answered; an empty one leaves the question unanswered.
    #[serde(default)]
    pub answer: String,
}

/// Why `answers` can't be taken, if they can't: too many, an answer without the question it
/// answers, or one too long.
pub(super) fn check(answers: &[Answer]) -> Result<()> {
    if answers.len() > MAX_ANSWERS {
        bail!("at most {MAX_ANSWERS} answers go with a draft: answer the questions that matter");
    }
    each(answers)
}

/// Why one of `answers` can't be taken, if one can't: an answer without the question it answers,
/// or one too long.
pub(super) fn each(answers: &[Answer]) -> Result<()> {
    for one in answers {
        if one.question.trim().is_empty() && !one.answer.trim().is_empty() {
            bail!("an answer needs the question it answers");
        }
        if one.question.chars().count() > MAX_ASKED {
            bail!("a question is over {MAX_ASKED} characters: give it as the draft asked it");
        }
        if one.answer.chars().count() > super::MAX_GOAL {
            bail!(
                "an answer is over {} characters: say it in fewer words",
                super::MAX_GOAL
            );
        }
    }
    Ok(())
}

/// The answered ones of `answers`, trimmed, with secrets redacted.
pub(super) fn answered(answers: &[Answer]) -> Vec<Answer> {
    answers
        .iter()
        .filter(|one| !one.question.trim().is_empty() && !one.answer.trim().is_empty())
        .map(|one| Answer {
            question: super::redacted(&one_line(&one.question)),
            answer: super::redacted(&one.answer),
        })
        .collect()
}

/// What the prompt asks the model to answer with: the plan's block, then the questions for the
/// owner in a block of their own, if any.
pub(super) const ANSWER: &str = "## Your answer\n\n\
    Answer with the plan in one fenced block:\n\n\
    ```plan\none setting, step, comment or claim (if it has any) per line\n```\n\n\
    If the plan needs something that none of the goal, the issue and the owner's decisions \
    settles, ask the owner about it after the plan's block, in a fenced block of its own with \
    one question per line:\n\n\
    ```questions\n- one question, which the owner can answer in a few words\n```\n\n\
    Leave the questions block out when nothing is open. Never put a question, a placeholder or \
    a note to the owner in the plan's text: the owner answers the questions, and the plan is \
    drafted again with the answers.\n";

/// The prompt's section with the owner's answers to an earlier draft's questions, as the
/// owner's decisions; empty without any.
pub(super) fn section(answers: &[Answer]) -> String {
    if answers.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = answers
        .iter()
        .map(|one| {
            format!(
                "- Question: {}\n  Answer: {}",
                one.question,
                one.answer.trim().replace('\n', "\n  ")
            )
        })
        .collect();
    format!(
        "## The owner's answers to your questions\n\n\
         An earlier draft asked the owner these questions, and the owner answered them: they \
         are the owner's decisions for this plan. Keep the plan to them, over the owner's other \
         decisions and any lesson where they disagree, and don't ask them again.\n\n{}\n\n",
        wrap("owner-answers", &lines.join("\n"))
    )
}

/// The model's answer `output` without its questions block (```` ```questions ````), and the
/// questions in it, one per line or list item; none without such a block.
pub(super) fn split(output: &str) -> (String, Vec<String>) {
    let lines: Vec<&str> = output.lines().collect();
    let (mut kept, mut questions) = (Vec::new(), Vec::new());
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n].trim();
        let ticks = line.len() - line.trim_start_matches('`').len();
        if ticks < 3 || !line[ticks..].trim().eq_ignore_ascii_case("questions") {
            kept.push(lines[n]);
            n += 1;
            continue;
        }
        // Its lines, up to the one that closes it: as many backticks or more, and nothing else.
        n += 1;
        let mut asked: Vec<String> = Vec::new();
        while n < lines.len() {
            let line = lines[n].trim();
            n += 1;
            if line.len() >= ticks && line.chars().all(|c| c == '`') {
                break;
            }
            match (item(line), asked.last_mut()) {
                (Some(question), _) => asked.push(question.to_owned()),
                (None, Some(last)) if !line.is_empty() => {
                    last.push(' ');
                    last.push_str(line);
                }
                (None, None) if !line.is_empty() => asked.push(line.to_owned()),
                _ => {}
            }
        }
        questions.extend(asked);
    }
    (kept.join("\n"), questions)
}

/// The text of list item `line` (`- `, `* `, `+ `, `1. ` or `1) `); none for a line that isn't
/// one.
fn item(line: &str) -> Option<&str> {
    if let Some(rest) = ["- ", "* ", "+ "]
        .iter()
        .find_map(|bullet| line.strip_prefix(bullet))
    {
        return Some(rest.trim());
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    let rest = &line[digits..];
    (digits > 0)
        .then(|| rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")))
        .flatten()
        .map(str::trim)
}

/// What the prompt that asks for a plan again says of `questions`, which the last answer
/// asked the owner; empty without any.
pub(super) fn asked_again(questions: &[String]) -> String {
    if questions.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = questions.iter().map(|q| format!("- {q}")).collect();
    format!(
        "\n\nYour last answer asked the owner these questions after the plan. Ask them again \
         after the plan you write now, in its questions block, unless it settles them:\n\n{}",
        wrap("your last questions", &lines.join("\n"))
    )
}

/// `questions`, then `more`: each on one line, with secrets redacted, cut to [`MAX_QUESTION`]
/// characters, once, at most [`MAX_QUESTIONS`] in all.
pub(super) fn merged(questions: Vec<String>, more: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for question in questions.into_iter().chain(more) {
        let question = clip(&one_line(&super::redacted(&question)), MAX_QUESTION);
        if question.is_empty() || out.iter().any(|q| q.eq_ignore_ascii_case(&question)) {
            continue;
        }
        if out.len() == MAX_QUESTIONS {
            break;
        }
        out.push(question);
    }
    out
}
