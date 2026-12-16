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

/// What a step's text says to tell its model to change no file.
const CHANGES_NOTHING: [&str; 12] = [
    "change nothing",
    "changes nothing",
    "change no file",
    "changes no file",
    "make no change",
    "makes no change",
    "report-only",
    "read-only review",
    "do not change any file",
    "don't change any file",
    "do not modify any file",
    "don't modify any file",
];

/// Words after [`CHANGES_NOTHING`] that let the step change some files after all ("change
/// nothing else", "change nothing but the docs").
const BUT: [&str; 5] = ["else", "but", "except", "other", "outside"];

/// The longest end of one failing check's output a fix round is told, in characters.
const CHECK_OUTPUT_CHARS: usize = 3_000;

/// Whether `step` is a model step whose own words tell it to change nothing: a review that
/// only reports what it finds.
pub(crate) fn changes_nothing(step: &Step) -> bool {
    if !step.runs_model() {
        return false;
    }
    let own = if step.brief.is_empty() {
        &step.prompt
    } else {
        &step.brief
    };
    let text = own.to_lowercase().replace(['\u{2018}', '\u{2019}'], "'");
    CHANGES_NOTHING.iter().any(|said| {
        text.match_indices(said).any(|(at, _)| {
            let after = text[at + said.len()..].trim_start_matches('s');
            let next = after.split_whitespace().next().unwrap_or_default();
            !BUT.iter().any(|but| next.starts_with(but))
        })
    })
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
    if !changes_nothing(review) {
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
