//! What changed between the plan the owner read and the final redraft (#4030).

use crate::plan::{Plan, Problem, parse_timeout, timeout_text};

/// Only exempt explicit requests. Mentioning a step while changing its wording, or asking
/// for a different limit than the one the model used, must not hide a loss.
#[derive(Default)]
struct Requested {
    removals: Vec<String>,
    limits: Vec<String>,
}

impl Requested {
    fn from_note(note: &str) -> Self {
        let mut asked = Self::default();
        let note = note.replace('`', "").replace(". ", "\n");
        for sentence in note.split(['\n', ';']) {
            // A list can share a verb: "Drop step docs, claim C-2 and wait: plan 42".
            let mut list = None;
            for part in sentence.split(',').flat_map(|s| s.split(" and ")) {
                let part = part.trim().trim_end_matches('.').trim_start_matches("and ");
                let part = part
                    .trim_start_matches("Please ")
                    .trim_start_matches("please ");
                let (verb, rest) = part.split_once(' ').unwrap_or((part, ""));
                let target = match verb.to_ascii_lowercase().as_str() {
                    "drop" | "remove" | "delete" | "omit" => {
                        list = Some(&mut asked.removals);
                        rest
                    }
                    "set" | "change" | "lower" | "reduce" | "shorten" | "cut" => {
                        list = Some(&mut asked.limits);
                        rest
                    }
                    _ => part,
                };
                if let Some(items) = &mut list {
                    let target = target.trim().trim_start_matches("the ");
                    items.push(target.replace('=', " ").replace("'s ", " "));
                }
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

    fn lowers(&self, id: &str, option: &str, after: u64) -> bool {
        self.limits.iter().any(|target| {
            let target = target.strip_prefix("step ").unwrap_or(target);
            let words: Vec<_> = target.split_whitespace().collect();
            let (step, key, value) = match words.as_slice() {
                [step, key, value]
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

/// Compare parsed options, not words in the task text. A note can ask for any of these
/// changes, so report them to the owner without sending the plan back to the model.
pub(crate) fn dropped_parts(previous: &Plan, revised: &Plan, note: &str) -> Vec<Problem> {
    let asked = Requested::from_note(note);
    let mut problems = Vec::new();
    for step in &previous.steps {
        let id = &step.id;
        let Some(now) = revised.steps.iter().find(|s| &s.id == id) else {
            if !asked.removes("step", id) {
                problems.push(warning(format!("The redraft dropped step {id}.")));
            }
            continue;
        };
        let before = step.task_attempts().unwrap_or(1);
        let after = now.task_attempts().unwrap_or(1);
        if after < before && !asked.lowers(id, "attempts", after.into()) {
            problems.push(warning(format!(
                "The redraft lowered the limit for step {id} from attempts={before} to attempts={after}."
            )));
        }
        if let (Some(before), Some(after)) = (step.effective_timeout(), now.effective_timeout())
            && after < before
            && !asked.lowers(id, "timeout", after)
        {
            problems.push(warning(format!(
                "The redraft shortened the limit for step {id} from timeout={} to timeout={}.",
                timeout_text(before),
                timeout_text(after)
            )));
        }
    }
    for claim in &previous.claims {
        if !revised.claims.iter().any(|c| c.id == claim.id) && !asked.removes("claim", &claim.id) {
            problems.push(warning(format!("The redraft dropped claim {}.", claim.id)));
        }
    }
    for wait in &previous.waits {
        if !revised.waits.contains(wait) && !asked.removes("wait:", &wait.to_string()) {
            problems.push(warning(format!("The redraft dropped `wait: {wait}`.")));
        }
    }
    if previous.wait_off && !revised.wait_off && !asked.removes("wait:", "off") {
        problems.push(warning("The redraft dropped `wait: off`.".into()));
    }
    problems
}
