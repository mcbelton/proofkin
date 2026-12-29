//! What changed between the plan the owner read and the final redraft (#4030).

use serde::Deserialize;

use super::questions::{self, Answer};
use crate::plan::{Plan, Problem, parse_timeout, timeout_text};

/// Only exempt explicit requests. Mentioning a step while changing its wording, or asking
/// for a different limit than the one the model used, must not hide a loss.
#[derive(Default)]
struct Requested {
    removals: Vec<String>,
    limits: Vec<String>,
}

/// What a verb in a note asks of the parts listed after it.
#[derive(Clone, Copy, PartialEq)]
enum Verb {
    Remove,
    Limit,
}

/// Words that keep what follows them out of the verb before: "Drop docs but keep fix and
/// review" asks to remove neither fix nor review.
const EXCLUDING: [&str; 16] = [
    "but",
    "don't",
    "don\u{2019}t",
    "except",
    "instead",
    "keep",
    "keeping",
    "leave",
    "leaving",
    "never",
    "not",
    "preserve",
    "preserving",
    "retain",
    "than",
    "without",
];

fn excludes(part: &str) -> bool {
    part.split_whitespace().any(|word| {
        let word = word.trim_end_matches(':').to_lowercase();
        EXCLUDING.contains(&word.as_str())
    })
}

/// Whether `target` only names a step, claim, wait or project, as an item of a list does.
fn names_one_part(target: &str) -> bool {
    let words: Vec<_> = target.split_whitespace().collect();
    matches!(words.as_slice(), [first, _] if first.trim_end_matches(':').eq_ignore_ascii_case("project"))
        || matches!(
            words.as_slice(),
            [_] | ["step" | "steps" | "claim" | "claims" | "wait:", _]
                | [_, "step" | "claim"]
                | ["wait:", "plan", _]
        )
}

impl Requested {
    fn from_note(note: &str) -> Self {
        let mut asked = Self::default();
        let note = note.replace('`', "").replace(". ", "\n");
        for sentence in note.split(['\n', ';']) {
            // A list can share a verb: "Drop step docs, claim C-2 and wait: plan 42".
            // A clause that isn't an item of that list ends it.
            let mut list = None;
            for part in sentence.split(',').flat_map(|s| s.split(" and ")) {
                let part = part.trim().trim_end_matches('.').trim_start_matches("and ");
                let part = part
                    .trim_start_matches("Please ")
                    .trim_start_matches("please ");
                if part.is_empty() {
                    continue;
                }
                let (first, rest) = part.split_once(' ').unwrap_or((part, ""));
                let first = first.to_ascii_lowercase();
                // "Take it out of project site" names the project apart from its verb.
                if matches!(first.as_str(), "take" | "move")
                    && let Some((_, from)) = rest.split_once("out of ")
                    && from.contains("project")
                {
                    list = None;
                    if !excludes(from) {
                        let from = from.trim_start_matches("the ");
                        asked.removals.push(from.to_owned());
                    }
                    continue;
                }
                let verb = match first.as_str() {
                    "drop" | "remove" | "delete" | "omit" => Some(Verb::Remove),
                    "add" | "set" | "change" | "lower" | "reduce" | "shorten" | "cut" => {
                        Some(Verb::Limit)
                    }
                    _ => None,
                };
                let target = if verb.is_some() { rest } else { part };
                let target = target.trim().trim_start_matches("the ");
                let inherited = verb.is_none() && list == Some(Verb::Remove);
                if excludes(target) || (inherited && !names_one_part(target)) {
                    list = None;
                    continue;
                }
                list = verb.or(list);
                let items = match list {
                    Some(Verb::Remove) => &mut asked.removals,
                    Some(Verb::Limit) => &mut asked.limits,
                    None => continue,
                };
                items.push(target.replace('=', " ").replace("'s ", " "));
            }
        }
        asked
    }

    fn removes(&self, kind: &str, id: &str) -> bool {
        let named = format!("{kind} {id}");
        let reversed = format!("{id} {kind}");
        self.removals.iter().any(|target| {
            target == &named || target == &reversed || (kind == "step" && target == id)
        })
    }

    /// Whether it asks to drop the plan's `project:` line, which names project `name`.
    fn removes_project(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.removals.iter().any(|target| {
            let target = target.to_lowercase();
            let words: Vec<_> = target
                .split_whitespace()
                .map(|word| word.trim_end_matches(':'))
                .collect();
            let words = match words.as_slice() {
                [words @ .., "line"] => words,
                words => words,
            };
            match words {
                ["project"] => true,
                ["project", named] | [named, "project"] => *named == name,
                _ => false,
            }
        })
    }

    fn lowers(&self, id: &str, option: &str, after: u64) -> bool {
        self.limits.iter().any(|target| {
            let target = target.strip_prefix("step ").unwrap_or(target);
            let words: Vec<_> = target.split_whitespace().collect();
            let (step, key, value) = match words.as_slice() {
                [key @ ("timeout" | "attempts"), value, "to", step]
                | [key @ ("timeout" | "attempts"), value, "to", "step", step]
                | [step, key, value]
                | [step, key, "to", value]
                | [step, "to", key, value]
                | [step, key, "from", _, "to", value]
                | [key, "for" | "on", step, "to", value]
                | [key, "for" | "on", "step", step, "to", value]
                | [key, value, "for" | "on", "step", step]
                | [key, value, "for" | "on", step] => (*step, *key, *value),
                _ => return false,
            };
            let amount = match key {
                "timeout" => parse_timeout(value).ok(),
                "attempts" => value.parse().ok(),
                _ => None,
            };
            step == id && key == option && amount == Some(after)
        })
    }
}

/// What the owner asked a redraft to change: their `note`, then each of their `answers`, on
/// lines of their own so that no list runs from one into the next. A plain yes asks for what its
/// question says; any other answer speaks for itself, so "No" to "Drop step docs?" asks nothing.
pub(super) fn asked_for(note: &str, answers: &[Answer]) -> String {
    let mut asked = note.to_owned();
    for one in answers {
        let said = one.answer.trim().trim_end_matches(['.', '!']);
        let agreed = ["yes", "yes please", "yes, please"]
            .iter()
            .any(|yes| said.eq_ignore_ascii_case(yes));
        let request = if agreed {
            proposed(&one.question)
        } else {
            Some(one.answer.as_str())
        };
        if let Some(request) = request {
            asked.push('\n');
            asked.push_str(request);
        }
    }
    asked
}

/// The project a redraft of `previous` stays in: the one that names, unless `note` (with the
/// owner's answers, see [`asked_for`]) asks to drop it.
pub(super) fn kept_project(previous: &Plan, note: &str) -> Option<String> {
    let project = previous.project.clone()?;
    (!Requested::from_note(note).removes_project(&project)).then_some(project)
}

/// The change `question` proposes, without its "Should I": none for one that asks several things
/// or offers a choice, which a yes doesn't settle.
fn proposed(question: &str) -> Option<&str> {
    let question = question.trim().strip_suffix('?')?;
    if question.contains('?') || question.split_whitespace().any(|word| word == "or") {
        return None;
    }
    let question = question.rsplit(". ").next()?;
    let asking = [
        "Should I ",
        "Should we ",
        "Should the plan ",
        "Shall I ",
        "Can I ",
        "May I ",
        "Do you want me to ",
    ];
    let change = asking.iter().find_map(|words| question.strip_prefix(words));
    Some(change.unwrap_or(question))
}

fn warning(message: String) -> Problem {
    Problem {
        step: None,
        claim: None,
        code: Some("dropped_part"),
        error: false,
        info: false,
        message,
        details: Vec::new(),
        fixes: Vec::new(),
    }
}

/// A part of the previous plan the revised one lacks, or a limit it lowers: which one, to find
/// the same loss again after an edit, and what the owner is told.
struct Loss {
    part: (&'static str, String),
    message: String,
}

/// Compare parsed options, not words in the task text. A note (with the owner's answers, see
/// [`asked_for`]) can ask for any of these changes, so report them to the owner without sending
/// the plan back to the model.
pub(crate) fn dropped_parts(previous: &Plan, revised: &Plan, note: &str) -> Vec<Problem> {
    losses(previous, revised, note)
        .into_iter()
        .map(|loss| warning(loss.message))
        .collect()
}

/// The revision the plan in the editor came from, which the page sends with each check of it.
#[derive(Deserialize)]
pub(crate) struct Revision {
    /// The plan the note was about.
    pub(crate) previous: String,
    /// The redraft as the model wrote it.
    pub(crate) drafted: String,
    #[serde(default)]
    pub(crate) note: String,
    /// The owner's answers to the questions of that plan's draft, which went with the note.
    #[serde(default)]
    pub(crate) answers: Vec<Answer>,
    /// The redraft was asked for a schedule, as [`super::Drafted::for_schedule`] says.
    #[serde(default)]
    pub(crate) for_schedule: bool,
}

/// The plan `text` a redraft is compared with, redacted. A redraft asked for a schedule leaves
/// out its claims and sign-offs on purpose (#4486), so they are no loss.
pub(super) fn previous_plan(text: &str, for_schedule: bool) -> Plan {
    let text = super::redacted(text);
    let text = if for_schedule {
        super::tidy::for_schedule(&text)
    } else {
        text
    };
    Plan::parse_lines(&text).0
}

/// The redraft's losses that `text`, the redraft as the owner edited it, still has. What the
/// owner removed or lowered themselves is no loss of the redraft's.
pub(crate) fn still_dropped(revision: &Revision, text: &str) -> Vec<Problem> {
    let parsed = |text: &str| Plan::parse_lines(text).0;
    let previous = previous_plan(&revision.previous, revision.for_schedule);
    let asked = asked_for(&revision.note, &questions::answered(&revision.answers));
    let drafted = losses(&previous, &parsed(&revision.drafted), &asked);
    losses(&previous, &parsed(text), &asked)
        .into_iter()
        .filter(|loss| drafted.iter().any(|first| first.part == loss.part))
        .map(|loss| warning(loss.message))
        .collect()
}

fn losses(previous: &Plan, revised: &Plan, note: &str) -> Vec<Loss> {
    let asked = Requested::from_note(note);
    let mut losses = Vec::new();
    let mut lost = |kind, id: &str, message| {
        losses.push(Loss {
            part: (kind, id.to_owned()),
            message,
        });
    };
    if let Some(name) = &previous.project
        && revised.project.is_none()
        && !asked.removes_project(name)
    {
        lost(
            "project",
            name,
            format!("The redraft dropped `project: {name}`."),
        );
    }
    for step in &previous.steps {
        let id = &step.id;
        let Some(now) = revised.steps.iter().find(|s| &s.id == id) else {
            if !asked.removes("step", id) {
                lost("step", id, format!("The redraft dropped step {id}."));
            }
            continue;
        };
        let before = step.task_attempts().unwrap_or(1);
        let after = now.task_attempts().unwrap_or(1);
        if after < before && !asked.lowers(id, "attempts", after.into()) {
            let message = format!(
                "The redraft lowered the limit for step {id} from attempts={before} to attempts={after}."
            );
            lost("attempts", id, message);
        }
        // Without a `timeout=` a step has no limit: a model's own limit is on each attempt, not
        // the whole step, and leaves out the time it waits for its checks.
        let before = step.timeout;
        if let Some(after) = now.timeout
            && before.is_none_or(|before| after < before)
            && !asked.lowers(id, "timeout", after)
        {
            let before = before.map_or("no time limit".to_owned(), |secs| {
                format!("timeout={}", timeout_text(secs))
            });
            let message = format!(
                "The redraft shortened the limit for step {id} from {before} to timeout={}.",
                timeout_text(after)
            );
            lost("timeout", id, message);
        }
    }
    for claim in &previous.claims {
        let id = &claim.id;
        if !revised.claims.iter().any(|c| &c.id == id) && !asked.removes("claim", id) {
            lost("claim", id, format!("The redraft dropped claim {id}."));
        }
    }
    for wait in &previous.waits {
        let text = wait.to_string();
        if !revised.waits.contains(wait) && !asked.removes("wait:", &text) {
            lost(
                "wait",
                &text,
                format!("The redraft dropped `wait: {text}`."),
            );
        }
    }
    if previous.wait_off && !revised.wait_off && !asked.removes("wait:", "off") {
        lost("wait", "off", "The redraft dropped `wait: off`.".into());
    }
    losses
}
