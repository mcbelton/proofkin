//! A review told to change nothing whose checks fail on the work it reviews (#2531): rather
//! than end the plan, it sends that work back. The model steps that made the work are done
//! again from it, told what the review said and what the failing checks printed, as a failed
//! step's send-back does on resume (see [`Rework::found`]); then the review runs again on the
//! new work. After [`FIX_ROUNDS`] such rounds the step fails, and its owner chooses how it
//! goes on when they resume the run: send its findings back once more, or run it again.

use std::collections::BTreeMap;

use super::rework::rework_targets;
use super::{Found, MAX_DEP_CHARS, Plan, Rework, Step, StepState, cut_text, result_labels};
use crate::evidence::CheckResult;
use crate::knowledge::union_labels;

/// The most rounds of fixes a review that changes nothing sends the work it reviews back for.
pub const FIX_ROUNDS: u32 = 2;

/// How a step's text says it changes no file (#3179).
#[derive(Clone, Copy, PartialEq)]
enum Said {
    /// An instruction to the step ("change nothing"): it counts at the start of a sentence or
    /// clause.
    Told,
    /// What a step does ("changes nothing"): it counts only when the step is its subject
    /// ("this step changes nothing"), not when something else is ("the action changes
    /// nothing").
    Does,
    /// What kind of step it is ("a report-only review").
    Is,
}

/// What a step's text says to tell its model to change no file.
const CHANGES_NOTHING: [(&str, Said); 12] = [
    ("change nothing", Said::Told),
    ("changes nothing", Said::Does),
    ("change no file", Said::Told),
    ("changes no file", Said::Does),
    ("make no change", Said::Told),
    ("makes no change", Said::Does),
    ("report-only", Said::Is),
    ("read-only review", Said::Is),
    ("do not change any file", Said::Told),
    ("don't change any file", Said::Told),
    ("do not modify any file", Said::Told),
    ("don't modify any file", Said::Told),
];

/// Words after [`CHANGES_NOTHING`] that let the step change some files after all ("change
/// nothing else", "change nothing but the docs").
const BUT: [&str; 5] = ["else", "but", "except", "other", "outside"];

/// Words after [`CHANGES_NOTHING`] that scope it to some files, so the step may change others
/// ("change nothing under `.proofkin/`", "change nothing in docs/").
const SCOPE: [&str; 9] = [
    "under", "in", "inside", "within", "below", "beneath", "at", "on", "to",
];

/// The [`SCOPE`] words that narrow an every-file scope again: "make no changes to any file
/// under `.proofkin/`".
const NARROW: [&str; 6] = ["under", "in", "inside", "within", "below", "beneath"];

/// What can follow a [`SCOPE`] word and still mean every file, matched as whole words: "change
/// nothing at all", "make no changes to any file", "change nothing in the repository", "make
/// no changes to files".
const EVERY_FILE: [&str; 22] = [
    "all",
    "any",
    "every",
    "file",
    "files",
    "this step",
    "this task",
    "this review",
    "this repo",
    "this repository",
    "this branch",
    "this pull request",
    "the repo",
    "the repository",
    "the branch",
    "the pull request",
    "the files",
    "the workspace",
    "your workspace",
    "the code",
    "the work",
    "the change",
];

/// What can follow a [`NARROW`] word at a clause's start without naming files: "in short,
/// change nothing".
const NOT_A_PLACE: [&str; 9] = [
    "short",
    "general",
    "particular",
    "addition",
    "summary",
    "brief",
    "practice",
    "the end",
    "other words",
];

/// Words that make a clause a condition: "if no page describes it, change nothing" changes
/// nothing in that one case only.
const IF: [&str; 4] = ["if", "unless", "when", "whenever"];

/// Words that can come right before an instruction at a clause's start ("review it and change
/// nothing").
const LEADS: [&str; 6] = ["and", "then", "but", "so", "please", "just"];

/// The [`LEADS`] that start a main clause again after a condition: "report each finding, if
/// any, and change nothing".
const MAIN: [&str; 3] = ["and", "but", "so"];

/// Words naming the step as the subject of what it does ("this step changes nothing").
const THE_STEP: [&str; 3] = ["step", "review", "task"];

/// Words that can come before [`THE_STEP`] ("this step", "your review").
const DETERMINERS: [&str; 3] = ["this", "the", "your"];

/// Words between a subject and what it is told or does: "you must change nothing", "this step
/// only changes nothing".
const MODALS: [&str; 8] = [
    "must", "should", "shall", "will", "only", "also", "still", "itself",
];

/// The longest end of one failing check's output a fix round is told, in characters.
const CHECK_OUTPUT_CHARS: usize = 3_000;

/// Whether `step` is a model step whose own words tell it to change nothing: a review that
/// only reports what it finds. Only an unconditional instruction to the step counts (#3179):
/// not one scoped to some files ("change nothing under `.proofkin/`"), one for a single case
/// ("if no page describes it, change nothing"), or what something else does ("without it, the
/// action changes nothing").
pub(crate) fn changes_nothing(step: &Step) -> bool {
    if !step.runs_model() {
        return false;
    }
    let own = if step.brief.is_empty() {
        &step.prompt
    } else {
        &step.brief
    };
    let text = unwrapped(&own.to_lowercase().replace(['\u{2018}', '\u{2019}'], "'"));
    CHANGES_NOTHING.iter().any(|&(said, how)| {
        text.match_indices(said)
            .any(|(at, _)| says_change_nothing(&text, at, said.len(), how))
    })
}

/// `text` with its wrapped lines joined: a line break inside a paragraph is a space; one
/// before or after a blank line, or before a list item, heading, quote or fence, stays.
fn unwrapped(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::with_capacity(text.len());
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            let wrapped = !lines[i - 1].trim().is_empty()
                && !line.trim().is_empty()
                && !starts_block(line.trim_start());
            out.push(if wrapped { ' ' } else { '\n' });
        }
        out.push_str(line);
    }
    out
}

/// Whether `line` starts a list item, heading, quote, table row or fence.
fn starts_block(line: &str) -> bool {
    let marker = line.split_whitespace().next().unwrap_or_default();
    let number = marker
        .strip_suffix(['.', ')'])
        .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    number
        || ["-", "*", "+", ">", "|"].contains(&marker)
        || marker.starts_with('#')
        || marker.starts_with("```")
}

/// Whether the phrase at `at`, `len` bytes long, in `text` tells its step to change nothing.
fn says_change_nothing(text: &str, at: usize, len: usize, how: Said) -> bool {
    if text[..at].ends_with(|c: char| c.is_alphanumeric()) {
        return false;
    }
    let after = text[at + len..].trim_start_matches('s');
    let word = after.split_whitespace().next().unwrap_or_default();
    if BUT.iter().any(|but| word.starts_with(but)) {
        return false;
    }
    if how != Said::Is && scoped(&tokens(until(after, ".;:,!?"))) {
        return false;
    }
    if conditional(since(text, at, ".;!?")) || conditional_after(until(after, ".;:!?")) {
        return false;
    }
    let clause: Vec<&str> = words(since(text, at, ".;:,!?")).collect();
    match how {
        Said::Is => true,
        Said::Told => {
            let tail = clause
                .rsplit(|w| LEADS.contains(w))
                .next()
                .unwrap_or_default();
            let subject = without_modals(tail);
            subject.is_empty() || subject == ["you"] || the_step(subject, false)
        }
        Said::Does => {
            let start = clause.iter().position(|w| !LEADS.contains(w));
            let subject = start.map_or(&[][..], |start| &clause[start..]);
            if subject
                .iter()
                .any(|w| IF.contains(w) || ["that", "whether"].contains(w))
            {
                return false;
            }
            let parts: Vec<&[&str]> = subject.split(|w| LEADS.contains(w)).collect();
            // The subject right before "changes nothing" governs it ("… and the action
            // changes nothing"); with none there, it is the first clause's ("this step reads
            // the diff and changes nothing").
            let own = without_modals(parts.last().copied().unwrap_or_default());
            if !own.is_empty() {
                return the_step(own, false);
            }
            parts.len() < 2 || the_step(parts[0], true)
        }
    }
}

/// Whether `clause`, the words after a phrase that says to change nothing, keep it to some
/// files: "under `.proofkin/`", "in docs/", "to any file under src/". Not "at all", "to any
/// file", "to files" or "in the repository".
fn scoped(clause: &[&str]) -> bool {
    let scope = |at: usize, words: &[&str]| {
        clause
            .get(at)
            .is_some_and(|w| words.contains(w) && clause.len() > at + 1)
    };
    let every = |at: usize| {
        EVERY_FILE
            .iter()
            .map(|every| every.split(' ').collect::<Vec<_>>())
            .find(|every| clause[at..].starts_with(every))
            .map(|every| every.len())
    };
    if !scope(0, &SCOPE) {
        return false;
    }
    let Some(long) = every(1) else {
        return true;
    };
    (1 + long..(4 + long).min(clause.len())).any(|at| scope(at, &NARROW) && every(at + 1).is_none())
}

/// Whether `part`, a clause before a phrase that says to change nothing, keeps it to some
/// files: "in .proofkin/plan-conventions.md, make no changes". Not "in short, ".
fn scope_part(part: &[&str]) -> bool {
    let start = part.iter().position(|w| !LEADS.contains(w));
    let part = start.map_or(&[][..], |start| &part[start..]);
    part.first().is_some_and(|w| NARROW.contains(w))
        && !NOT_A_PLACE
            .iter()
            .any(|idiom| part[1..].starts_with(&idiom.split(' ').collect::<Vec<_>>()))
        && scoped(part)
}

/// Whether the end of `sentence`, the text before a phrase since its sentence began, is under
/// a condition or kept to some files: "if no page describes it, ", "and when it passes, ", "in
/// docs/, ". One that opens the sentence holds to its end ("if no page describes it, report
/// that, and "); a later one ends at a main clause after it ("…, if any, and "), as does "if
/// any" alone.
fn conditional(sentence: &str) -> bool {
    let mut under = false;
    let mut leading = false;
    let mut main = false;
    for part in sentence.split([',', ':']) {
        let part: Vec<&str> = words(part).collect();
        if part.is_empty() {
            continue;
        }
        let first = part.iter().find(|w| !LEADS.contains(w));
        let condition = first.is_some_and(|w| IF.contains(w)) && part != ["if", "any"];
        if condition || scope_part(&part) {
            under = true;
            leading |= !main;
        } else {
            if part.first().is_some_and(|w| MAIN.contains(w)) {
                under = false;
            }
            main = true;
        }
    }
    under || leading
}

/// Whether `clause`, the text after a phrase that says to change nothing up to its clause's
/// end, puts it under a condition before any main clause starts: "change nothing at all if it
/// passes", "change nothing, if it passes". Not "even if", "if any" alone, or "…, and report
/// it when it passes".
fn conditional_after(clause: &str) -> bool {
    for part in clause.split(',') {
        let part: Vec<&str> = words(part).collect();
        if part == ["if", "any"] {
            continue;
        }
        for (i, w) in part.iter().enumerate() {
            if MAIN.contains(w) {
                return false;
            }
            if IF.contains(w) && (i == 0 || part[i - 1] != "even") {
                return true;
            }
        }
    }
    false
}

/// `words` without the [`MODALS`] at their end: "you must" is "you".
fn without_modals<'w>(words: &'w [&'w str]) -> &'w [&'w str] {
    let keep = words.len()
        - words
            .iter()
            .rev()
            .take_while(|w| MODALS.contains(w))
            .count();
    &words[..keep]
}

/// Whether `subject` names the step ("this step", "the review step", "your task"), with
/// nothing after it but [`MODALS`]; or, when `more` follows it, with a verb next ("this step
/// reads the diff and …", not "the task runner reads the config and …").
fn the_step(subject: &[&str], more: bool) -> bool {
    let noun = match subject {
        [first, rest @ ..] if DETERMINERS.contains(first) => rest,
        _ => subject,
    };
    (0..noun.len().min(2))
        .filter(|&at| THE_STEP.contains(&noun[at]))
        .any(|at| {
            let rest = &noun[at + 1..];
            if !more {
                return without_modals(rest).is_empty();
            }
            rest.iter()
                .find(|w| !MODALS.contains(w))
                .is_none_or(|w| w.ends_with('s') && !w.ends_with("ss") && !w.ends_with("us"))
        })
}

/// The part of `text` before `at` since the last of `ends` that ends a sentence or clause
/// there: one followed by a space, or a line's end.
fn since<'t>(text: &'t str, at: usize, ends: &str) -> &'t str {
    let before = &text[..at];
    let start = before
        .char_indices()
        .rev()
        .find(|&(i, c)| {
            let rest = &before[i + c.len_utf8()..];
            c == '\n' || (ends.contains(c) && rest.starts_with(char::is_whitespace))
        })
        .map_or(0, |(i, c)| i + c.len_utf8());
    &before[start..]
}

/// The start of `text` up to the first of `ends` that ends a sentence or clause there: one
/// followed by a space or the text's end, or a line's end.
fn until<'t>(text: &'t str, ends: &str) -> &'t str {
    let end = text
        .char_indices()
        .find(|&(i, c)| {
            let rest = &text[i + c.len_utf8()..];
            c == '\n' || (ends.contains(c) && rest.chars().next().is_none_or(char::is_whitespace))
        })
        .map_or(text.len(), |(i, _)| i);
    &text[..end]
}

/// The whitespace-separated tokens of `clause`, without the markup or punctuation around
/// them: "`all_tests/`" is "all_tests", "files." is "files".
fn tokens(clause: &str) -> Vec<&str> {
    clause
        .split_whitespace()
        .map(|w| {
            let bare = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && c != '_');
            if bare.is_empty() { w } else { bare }
        })
        .collect()
}

/// The words of `clause`, without markup or punctuation, and leaving out list numbers.
fn words(clause: &str) -> impl Iterator<Item = &str> {
    clause
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\''))
        .filter(|w| !w.is_empty() && !w.chars().all(|c| c.is_ascii_digit()))
}

/// Whether `step` only reports (#2615): a model step told to change nothing that starts from
/// no step's work, such as a diagnosis. It makes no work for a later step to build on: that
/// step takes its result, not its patch.
pub(crate) fn reports_only(step: &Step) -> bool {
    step.apply.is_empty() && changes_nothing(step)
}

/// The checks that failed on the work a step ended with, signed by the peer that ran them:
/// those the work caused, not ones that fail without it too. Empty for any other end.
fn failed_checks(state: &StepState) -> Vec<&CheckResult> {
    match state {
        StepState::Failed {
            peer: Some(_),
            evidence: Some(evidence),
            verified: true,
            machine_stop: None,
            ..
        } => evidence
            .checks
            .iter()
            .filter(|c| !c.passed && !c.deferred())
            .collect(),
        _ => Vec::new(),
    }
}

/// What a failed step found in the work it built on, for the steps that made that work: the
/// output of each check that failed on it, then what the step said. Its error alone when no
/// check failed.
pub(crate) fn findings(state: &StepState) -> String {
    let error = match state {
        StepState::Failed { error, .. } => error.as_str(),
        StepState::Skipped { reason } => reason.as_str(),
        _ => "",
    };
    let failed = failed_checks(state);
    if failed.is_empty() {
        return cut_text(error, MAX_DEP_CHARS);
    }
    let mut text = String::from("These checks failed on the work:\n");
    for check in failed {
        let output = check.output.trim_end();
        let count = output.chars().count();
        let end: String = output
            .chars()
            .skip(count.saturating_sub(CHECK_OUTPUT_CHARS))
            .collect();
        let cut = if count > CHECK_OUTPUT_CHARS {
            "[... the start is cut]\n"
        } else {
            ""
        };
        text += &format!(
            "\n### Check `{}` (`{}`): {}\n{cut}{end}\n",
            check.name,
            check.command,
            check.outcome()
        );
    }
    text += &format!("\nWhat the step said:\n\n{error}");
    cut_text(&text, MAX_DEP_CHARS)
}

/// A round of fixes a review that changes nothing sends its work back for (see
/// [`fix_round`]).
pub(super) struct FixRound<'a> {
    /// The peer the review ran on.
    pub peer: String,
    /// The steps done again from their earlier work, each with what it is told.
    pub reworks: Vec<(String, Rework)>,
    /// Those and the steps between them and the review, which run again too, in plan order.
    pub again: Vec<&'a Step>,
    /// The checks that failed, for the review's card: "clippy, test".
    pub failed: String,
}

/// The round of fixes `review`, which ended in `state`, sends the work it reviewed back for:
/// if it is a model step told to change nothing (see [`changes_nothing`]), checks failed on
/// that work, and model steps whose work it applies (`apply=`) made it. None otherwise: the
/// step ends as it did.
pub(super) fn fix_round<'a>(
    plan: &'a Plan,
    review: &Step,
    state: &StepState,
    states: &BTreeMap<String, StepState>,
) -> Option<FixRound<'a>> {
    // A review its own answer failed isn't run again (#4569), whatever its checks said.
    if !changes_nothing(review) || state.failed_on_answer() {
        return None;
    }
    let StepState::Failed {
        peer: Some(peer), ..
    } = state
    else {
        return None;
    };
    let failed = failed_checks(state);
    if failed.is_empty() {
        return None;
    }
    let made: Vec<&Step> = plan
        .steps
        .iter()
        .filter(|s| review.apply.contains(&s.id) && s.runs_model())
        .filter(|s| {
            matches!(
                states.get(&s.id),
                Some(StepState::Done { patch: Some(_), .. })
            )
        })
        .collect();
    if made.is_empty() {
        return None;
    }
    let (fixers, again) = rework_targets(plan, review, made, states);
    let found = Found {
        step: review.id.clone(),
        peer: peer.to_owned(),
        result: findings(state),
    };
    let review_labels = result_labels(state).unwrap_or_default();
    let reworks = fixers
        .iter()
        .filter_map(|fixer| {
            let done = states.get(&fixer.id)?;
            let StepState::Done { patch, .. } = done else {
                return None;
            };
            let rework = Rework {
                signoff: review.id.clone(),
                by: peer.to_owned(),
                note: String::new(),
                patch: patch.clone(),
                labels: union_labels(&result_labels(done).unwrap_or_default(), &review_labels),
                previous_answer: None,
                found: vec![found.clone()],
                built_on: done.built_on().cloned(),
                made_by: done.makers(),
            };
            Some((fixer.id.clone(), rework))
        })
        .collect();
    let failed: Vec<&str> = failed.iter().map(|c| c.name.as_str()).collect();
    Some(FixRound {
        peer: peer.clone(),
        reworks,
        again,
        failed: failed.join(", "),
    })
}

/// `state`, the end of a review that changes nothing after its last round of fixes, saying
/// so and how its owner goes on.
pub(super) fn out_of_rounds(mut state: StepState) -> StepState {
    if let StepState::Failed { error, .. } = &mut state {
        error.push_str(&format!(
            "\n\nIts checks still fail after {FIX_ROUNDS} rounds of fixes, the most a review \
             that changes nothing sends the work back for. Resume the run to choose: send its \
             findings back to be fixed once more, or run it again."
        ));
    }
    state
}

/// The plan check's note on a review told to change nothing whose checks can fail with one
/// attempt (#2531): when they do, the work goes back for fixes, and the review runs again.
pub(super) fn plan_notes(plan: &Plan) -> Vec<super::Problem> {
    plan.steps
        .iter()
        .filter(|s| !s.checks.is_empty() && s.attempts.unwrap_or(1) <= 1 && changes_nothing(s))
        .map(|s| super::Problem {
            step: Some(s.id.clone()),
            claim: None,
            code: Some("review-changes-nothing"),
            error: false,
            info: true,
            details: Vec::new(),
            message: format!(
                "{} is told to change nothing, so a check of verify={} that fails on the work \
                 it reviews can't pass here: the work goes back to the steps that made it, with \
                 what {} found, for at most {FIX_ROUNDS} rounds of fixes. To have it fix what \
                 it finds itself, ask it to fix its findings and say what it changed.",
                s.id,
                s.checks.join(","),
                s.id
            ),
            fixes: Vec::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{Evidence, EvidenceKind};

    fn check(name: &str, passed: bool, output: &str) -> CheckResult {
        CheckResult {
            name: name.into(),
            command: format!("cargo {name}"),
            exit_code: Some(if passed { 0 } else { 101 }),
            passed,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1200,
            output: output.into(),
            cost: None,
        }
    }

    fn failed_with(checks: Vec<CheckResult>) -> StepState {
        let id = iroh::SecretKey::generate().public();
        let mut evidence = Evidence::new(EvidenceKind::Task, "worker", id, id, 1);
        evidence.checks = checks;
        StepState::Failed {
            peer: Some("worker".into()),
            error: "1. src/a.rs:3 unwraps a missing file".into(),
            evidence: Some(evidence),
            verified: true,
            model: None,
            note: None,
            machine_stop: None,
            judged: None,
        }
    }

    fn done(patch: &str) -> StepState {
        StepState::Done {
            peer: "worker".into(),
            output: "wrote it".into(),
            evidence: None,
            verified: true,
            patch: Some(patch.into()),
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    const PLAN: &str = "impl @worker:app create feature.txt\n\
        review after impl @worker:app apply=impl verify=clippy Change nothing. Report each \
        finding with its file and line.";

    #[test]
    fn a_review_told_to_change_nothing_is_told_apart_from_one_that_changes_some_files() {
        let says = |text: &str| {
            let plan = Plan::parse(&format!("review @worker:app {text}")).unwrap();
            changes_nothing(&plan.steps[0])
        };
        for nothing in [
            "Change nothing. Report each finding with its file and line.",
            "Review it and make no changes",
            "A report-only review of the diff",
            "Review it: don\u{2019}t change any file",
        ] {
            assert!(says(nothing), "{nothing}");
        }
        for some in [
            "Review the whole change against the goal, and fix what it finds",
            "Join the work of core and docs: resolve any conflict, and change nothing else",
            "Change nothing but the docs",
            "Fix the bug; change nothing outside src/",
        ] {
            assert!(!says(some), "{some}");
        }
        let signoff = Plan::parse("ok approve @me Change nothing, just approve").unwrap();
        assert!(!changes_nothing(&signoff.steps[0]));
    }

    /// Issue #3179: a scoped exclusion, a description of something else, and a conditional
    /// aren't an instruction to the step to change nothing; an unconditional one still is.
    #[test]
    fn only_an_unconditional_instruction_to_the_step_counts_as_changing_nothing() {
        let says = |text: &str| {
            let plan = Plan::parse(&format!("review @worker:app {text}")).unwrap();
            changes_nothing(&plan.steps[0])
        };
        for some in [
            "Change docs/x.md. Change nothing under `.proofkin/`.",
            "Change docs/x.md and change nothing in docs/old/.",
            "Each action requires an explicit confirmation; without it, the action changes nothing.",
            "Fix the reader so a failed read changes nothing.",
            "Change docs/x.md. If no page in docs/ describes it, change nothing and say so.",
            "Change docs/x.md. Unless a page in docs/ describes it, change nothing and say so.",
            "Change docs/x.md. When no page in docs/ describes it, change nothing and say so.",
            "Fix what you find; otherwise change nothing.",
            "Change docs/x.md, or change nothing if it already says so.",
            "Fix what you find; change nothing within src/.",
            "Fix what you find and make no changes to any file under `.proofkin/`.",
            "Read the diff; it changes nothing.",
            "The review fails when this step changes nothing.",
            "Fix the docs. When the check already passes, change nothing.",
            "Fix what you find, and if nothing is wrong, change nothing.",
            "Change nothing else.",
            "Change nothing, if the check already passes.",
            "Change nothing at all if the check already passes.",
            "In .proofkin/plan-conventions.md, make no changes; fix tests/net.rs.",
            "This step checks the action and the action changes nothing.",
            "Fix what you find; change nothing in all_tests/.",
            "Fix what you find; change nothing in the repository's src/ directory.",
            "If no page describes it, report that, and change nothing.",
            "Implement a dry run. The task runner reads the config and changes nothing.",
            "If the check already passes,\n  change nothing.",
        ] {
            assert!(!says(some), "{some}");
        }
        for nothing in [
            "Review the change and report what you find; change nothing.",
            "Review the change and change nothing at all.",
            "Review it and make no changes to any file.",
            "Review it and make no changes to any file in the repository.",
            "Review the diff and make no changes to files.",
            "Read the diff. This step changes nothing: report each finding.",
            "This step reads the diff and changes nothing.",
            "The review step reads the diff and changes nothing.",
            "- Change nothing, and commit and push nothing.",
            "Diagnose the failure and change no files.",
            "Report what you find. If unsure, ask; change nothing.",
            "Review the change. You must change nothing.",
            "Report each finding, if any, and change nothing.",
            "This is a report-only review in which you change nothing.",
            "Change nothing, even if a check fails.",
            "In short, change nothing.",
            "Review the change.\n  - If you find nothing, say so\n  - Change nothing",
        ] {
            assert!(says(nothing), "{nothing}");
        }
    }

    /// A review that applies work and fixes what it finds, kept out of `.proofkin/` (#3179).
    const FIXING: &str = "impl @worker:app create feature.txt\n\
        review after impl @worker:app apply=impl verify=clippy Review the whole change and fix \
        what you find; change nothing under `.proofkin/`.";

    #[test]
    fn a_fixing_review_kept_out_of_a_folder_gets_no_change_nothing_note() {
        let plan = Plan::parse(FIXING).unwrap();
        assert!(plan.steps[1].checks == ["clippy"] && plan.steps[1].apply == ["impl"]);
        assert!(plan_notes(&plan).is_empty());
    }

    #[test]
    fn a_fixing_review_kept_out_of_a_folder_fixes_its_own_failed_checks() {
        let plan = Plan::parse(FIXING).unwrap();
        let states: BTreeMap<String, StepState> = [("impl".to_owned(), done("the patch"))].into();
        let failed = failed_with(vec![check("clippy", false, "error")]);
        assert!(fix_round(&plan, &plan.steps[1], &failed, &states).is_none());
        // The same review told to change nothing sends the work back.
        let reporting = Plan::parse(&FIXING.replace(" under `.proofkin/`", "")).unwrap();
        assert!(fix_round(&reporting, &reporting.steps[1], &failed, &states).is_some());
    }

    #[test]
    fn a_review_that_changes_nothing_sends_the_work_its_failed_check_ran_on_back_with_its_output() {
        let plan = Plan::parse(PLAN).unwrap();
        let states: BTreeMap<String, StepState> = [("impl".to_owned(), done("the patch"))].into();
        let state = failed_with(vec![
            check("fmt", true, ""),
            check(
                "clippy",
                false,
                "error: unused variable `x`\n --> src/a.rs:3:9",
            ),
        ]);
        let round = fix_round(&plan, &plan.steps[1], &state, &states).unwrap();
        assert_eq!(round.failed, "clippy");
        assert_eq!(
            round
                .again
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["impl"]
        );
        let [(fixer, rework)] = round.reworks.as_slice() else {
            panic!("one step fixes it");
        };
        assert_eq!(fixer, "impl");
        assert_eq!(rework.patch.as_deref(), Some("the patch"));
        assert_eq!(
            (rework.signoff.as_str(), rework.by.as_str()),
            ("review", "worker")
        );
        let found = &rework.found[0].result;
        assert!(
            found.starts_with("These checks failed on the work:\n\n### Check `clippy`")
                && found.contains("error: unused variable `x`\n --> src/a.rs:3:9")
                && found.ends_with("What the step said:\n\n1. src/a.rs:3 unwraps a missing file")
                && !found.contains("`fmt`"),
            "{found}"
        );
        let told = super::super::rework::rework_text(rework);
        assert!(
            told.contains("Step review on worker found these problems in your work")
                && told.contains("Your earlier work on this step is applied"),
            "{told}"
        );
    }

    #[test]
    fn only_a_review_that_changes_nothing_whose_checks_failed_on_made_work_sends_it_back() {
        let plan = Plan::parse(PLAN).unwrap();
        let review = &plan.steps[1];
        let states: BTreeMap<String, StepState> = [("impl".to_owned(), done("the patch"))].into();
        let failed = failed_with(vec![check("clippy", false, "error")]);
        // The model's run failed, with no check failing.
        let stopped = StepState::failed(Some("worker".into()), "model error".into());
        assert!(fix_round(&plan, review, &stopped, &states).is_none());
        // A check that fails without the change too: the work didn't cause it.
        let mut anyway = failed_with(vec![check("clippy", false, "error")]);
        if let StepState::Failed {
            evidence: Some(e), ..
        } = &mut anyway
        {
            e.checks[0].fails_without_change = true;
        }
        assert!(fix_round(&plan, review, &anyway, &states).is_none());
        // Unsigned evidence.
        let mut unsigned = failed.clone();
        if let StepState::Failed { verified, .. } = &mut unsigned {
            *verified = false;
        }
        assert!(fix_round(&plan, review, &unsigned, &states).is_none());
        // A review that may fix what it finds fails as before.
        let fixing = Plan::parse(&PLAN.replace("Change nothing.", "Fix what you find.")).unwrap();
        assert!(fix_round(&fixing, &fixing.steps[1], &failed, &states).is_none());
        // impl made no work to send back.
        let mut none = states.clone();
        if let Some(StepState::Done { patch, .. }) = none.get_mut("impl") {
            *patch = None;
        }
        assert!(fix_round(&plan, review, &failed, &none).is_none());
        assert!(fix_round(&plan, review, &failed, &states).is_some());
    }

    #[test]
    fn after_its_last_round_the_review_fails_saying_the_owner_chooses() {
        let state = out_of_rounds(failed_with(vec![check("clippy", false, "error")]));
        let StepState::Failed { error, .. } = state else {
            panic!("still failed");
        };
        assert!(
            error.ends_with(
                "after 2 rounds of fixes, the most a review that changes nothing sends the work \
                 back for. Resume the run to choose: send its findings back to be fixed once \
                 more, or run it again."
            ),
            "{error}"
        );
    }

    #[test]
    fn the_plan_check_notes_a_review_that_changes_nothing_with_checks_and_one_attempt() {
        let notes = plan_notes(&Plan::parse(PLAN).unwrap());
        let [note] = notes.as_slice() else {
            panic!("{notes:?}");
        };
        assert!(note.info && !note.error && note.step.as_deref() == Some("review"));
        assert!(note.message.contains("verify=clippy"), "{}", note.message);
        let retried = PLAN.replace("verify=clippy", "verify=clippy attempts=2");
        assert!(plan_notes(&Plan::parse(&retried).unwrap()).is_empty());
        let unchecked = PLAN.replace(" verify=clippy", "");
        assert!(plan_notes(&Plan::parse(&unchecked).unwrap()).is_empty());
    }
}
