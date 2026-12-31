//! What a model step's own answer says of its work (#4569). A model that couldn't do its work
//! still answers, so its step would end done: here the boss that runs the plan reads the
//! answer, before it is saved as knowledge, proves a claim or reaches a later step. The step
//! fails when the answer's last line starts with [`NOT_DONE`], or when it doesn't match the
//! step's `expect=`. Its peer never learns the pattern: a peer of any release only gets the
//! step's task.

use anyhow::Result;

use super::{MAX_DEP_CHARS, Step, StepState, cut_text};
use crate::agent::Delivered;
use crate::evidence::{EvidenceKind, KEPT_WORK_COMMITTED};

/// How the last line of an answer starts whose model couldn't do its work.
pub(super) const NOT_DONE: &str = "NOT DONE:";

/// How the note of a step its own answer failed ends in a team's record, which goes to its
/// requester without that answer.
const ANSWER_FAILED: &str = "its own answer failed it";

/// `result` of `step` as its model's answer leaves it: one whose answer fails the step is not
/// ok, with why as its output, and what it sent back, as its peer signed it, comes with it.
/// `remade`: the step is made again from its kept work, so a model that ran only resolved that
/// work's conflicts: its answer isn't held to `expect=`, but may still say it isn't done.
pub(super) fn judge(
    step: &Step,
    remade: bool,
    result: Result<Delivered>,
) -> (Result<Delivered>, Option<String>) {
    let Ok(mut delivered) = result else {
        return (result, None);
    };
    if step.runs_model()
        && let Some(why) = gave_up(&delivered)
    {
        delivered.stopped = None;
        let output = std::mem::replace(&mut delivered.output, why);
        return (Ok(delivered), Some(output));
    }
    // Its kept work committed as it was: no model ran, and the answer that came with that work
    // was judged when it was made (#2176).
    let committed =
        remade && delivered.answer.is_none() && delivered.output.starts_with(KEPT_WORK_COMMITTED);
    if !step.runs_model() || committed || !answered(&delivered) {
        return (Ok(delivered), None);
    }
    let expect = step.expect.as_deref().filter(|_| !remade);
    let (said, sure) = answer(&delivered);
    let why = match expect {
        Some(pattern) if !sure && not_done(said).is_none() => Some(format!(
            "Its worker's release doesn't say which part of its output is its model's last \
             answer, so expect={pattern} can't be checked: upgrade Proofkin on that worker"
        )),
        _ => failure(expect, said),
    };
    let Some(why) = why else {
        return (Ok(delivered), None);
    };
    delivered.ok = false;
    // Its checks may have stopped after its model answered: no other machine changes the answer.
    delivered.stopped = None;
    let output = std::mem::replace(&mut delivered.output, why);
    (Ok(delivered), Some(output))
}

/// Why the step of `delivered` failed, if its model said it couldn't do its work and left files
/// that can't be committed: the model's reason, then what its peer says of them. Nothing is
/// signed for such a task, but its peer says where the model's words are.
fn gave_up(delivered: &Delivered) -> Option<String> {
    if delivered.ok
        || delivered.refused
        || delivered.evidence.is_some()
        || delivered.model_refused.is_some()
    {
        return None;
    }
    let at = delivered.answer.clone()?;
    let why = failure(None, delivered.output.get(at.clone())?)?;
    Some(why + &delivered.output[at.end..])
}

/// Whether `delivered` holds an answer to judge: its model finished, whatever its checks said.
/// A task that stopped has one only where its peer says so, as its checks stopped then and not
/// its model. A result whose evidence isn't its peer's fails for that instead.
fn answered(delivered: &Delivered) -> bool {
    let ran = match &delivered.evidence {
        Some(evidence) => delivered.verified && evidence.kind == EvidenceKind::Task,
        None => delivered.ok,
    };
    let finished = delivered.stopped.is_none() || delivered.answer.is_some();
    ran && finished && !delivered.refused && delivered.model_refused.is_none()
}

/// What the model of `delivered` answered, without what its peer wrote around it, and whether
/// that is sure to be its last answer only: where its peer says it is, else as
/// [`last_attempt`] finds it.
fn answer(delivered: &Delivered) -> (&str, bool) {
    let at = delivered.answer.clone();
    match at.and_then(|at| delivered.output.get(at)) {
        Some(said) => (said, true),
        None => last_attempt(delivered),
    }
}

/// The last attempt's part of what an older peer sent back, which doesn't say where its model's
/// answer is, and whether it is sure to be that. Each attempt after the first follows a line
/// that numbers it: they must be as many as its signed record says, in order, as a model may
/// write such a line too.
fn last_attempt(delivered: &Delivered) -> (&str, bool) {
    let all = crate::factory::runner::answer_of(&delivered.output);
    let all = crate::llm::changes::without_summary(all);
    // Before a fallback's answer comes why the first model's run failed, unmarked.
    let (attempts, fell_back) = delivered
        .evidence
        .as_ref()
        .map_or((1, false), |e| (e.attempts.max(1), e.fallback.is_some()));
    let (mut said, mut at, mut in_order) = (all, 1, true);
    for (start, gap) in all.match_indices("\n\n") {
        let rest = &all[start + gap.len()..];
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        let Some((number, past)) = attempt_line(line) else {
            continue;
        };
        in_order &= number == if past { at } else { at + 1 };
        at = number;
        said = after;
    }
    if in_order && at == attempts && !fell_back {
        (said, true)
    } else {
        (all, false)
    }
}

/// The attempt that `line` of a worker's output says comes next, and whether it is the same
/// one going on past its model's time limit; none for any other line.
fn attempt_line(line: &str) -> Option<(u32, bool)> {
    let (number, rest) = line.strip_prefix("Attempt ")?.split_once(" of ")?;
    let (of, why) = rest.split_once(", ")?;
    of.parse::<u32>().ok()?;
    let past = why.starts_with(crate::agent::PAST_LIMIT);
    (past || why.starts_with("after ")).then_some((number.parse().ok()?, past))
}

/// Why the model of `answer` couldn't do its work, if the last line says so.
fn not_done(answer: &str) -> Option<&str> {
    let last = answer.trim().lines().next_back()?;
    last.trim_start().strip_prefix(NOT_DONE)
}

/// The last line of `answer`, a model's own words, redacted, if it says that the model couldn't
/// do its work.
pub(crate) fn not_done_line(answer: &str) -> Option<String> {
    let why = not_done(answer)?;
    Some(crate::redact::redact(&format!("{NOT_DONE}{why}")).0)
}

/// Why `answer` fails a step whose `expect=` is `expect`, if it does. It holds the model's own
/// words, so it is redacted.
fn failure(expect: Option<&str>, answer: &str) -> Option<String> {
    let answer = answer.trim();
    let said = if let Some(why) = not_done(answer) {
        match crate::redact::redact(why.trim()).0 {
            why if why.is_empty() => "Not done: its model didn't say why".to_owned(),
            why => format!("Not done: {}", cut_text(&why, MAX_DEP_CHARS)),
        }
    } else {
        let pattern = expect?;
        if answer.is_empty() {
            format!("Its answer is empty: it doesn't match expect={pattern}")
        } else if matches(pattern, answer) {
            return None;
        } else {
            let answer = crate::redact::redact(answer).0;
            format!(
                "Its answer doesn't match expect={pattern}\n\nIts answer:\n\n{}",
                cut_text(&answer, MAX_DEP_CHARS)
            )
        }
    };
    Some(said)
}

/// Whether the whole of `answer` matches `pattern`, letter case ignored: `*` stands for any
/// text, line breaks included, and every other character for itself.
fn matches(pattern: &str, answer: &str) -> bool {
    let mut plain = String::new();
    for c in fold_case(pattern).chars() {
        match c {
            '?' => plain += "[?]",
            '[' => plain += "[[]",
            c => plain.push(c),
        }
    }
    crate::llm::policy::wildcard_matches(&plain, &fold_case(answer))
}

/// `text` with letter case folded, letter by letter, so none depends on those around it. Its
/// lowercase isn't enough: `σ` and `ς` are both lowercase, of the same `Σ`.
fn fold_case(text: &str) -> String {
    let mut folded = String::new();
    for c in text.chars() {
        // A letter of its own, though its uppercase is that of `i`.
        if c == 'ı' {
            folded.push(c);
            continue;
        }
        let upper = c.to_lowercase().flat_map(char::to_uppercase);
        folded.extend(upper.flat_map(char::to_lowercase));
    }
    folded
}

impl StepState {
    /// The state of a step its answer failed (see [`judge`]), which keeps `output`, all its peer
    /// sent back: what its signed evidence is checked against.
    pub(crate) fn judged_on(mut self, output: Option<String>) -> Self {
        if let StepState::Failed { judged, .. } = &mut self {
            *judged = output;
        }
        self
    }

    /// Whether the step's own answer failed it (#4569): nothing the boss does by itself tries it
    /// again.
    pub(crate) fn failed_on_answer(&self) -> bool {
        let StepState::Failed { judged, note, .. } = self else {
            return false;
        };
        let noted = |note: &String| note.ends_with(ANSWER_FAILED);
        judged.is_some() || note.as_ref().is_some_and(noted)
    }

    /// Leaves out what a step its own answer failed was sent back, which older releases don't
    /// know, and the evidence signed for it, which nothing left could be checked against. Its
    /// note says instead that its answer failed it, so [`Self::failed_on_answer`] still holds.
    pub(crate) fn without_judged(&mut self) {
        if let StepState::Failed {
            judged,
            evidence,
            verified,
            note,
            ..
        } = self
            && judged.take().is_some()
        {
            *evidence = None;
            *verified = false;
            *note = Some(match note.take() {
                Some(note) => format!("{note}; {ANSWER_FAILED}"),
                None => ANSWER_FAILED.to_owned(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::Evidence;
    use crate::plan::{NOT_DONE_NOTE, Plan};

    /// What a peer from before answers were marked sends back for a step whose model said
    /// `answer`: that, then its summary.
    fn older(answer: &str) -> Delivered {
        Delivered {
            ok: true,
            output: format!("{answer}\n\n---\n**Model** `gpt-5` (copilot)\n"),
            ..Delivered::default()
        }
    }

    /// The step `line` says.
    fn step(line: &str) -> Step {
        Plan::parse(line).unwrap().steps.remove(0)
    }

    /// Why a step with `expect=pattern` fails on `answer`, if it does.
    fn fails(pattern: &str, answer: &str) -> Option<String> {
        let step = step(&format!("sync @w1:app expect={pattern} Sync it"));
        let (result, judged) = judge(&step, false, Ok(older(answer)));
        let delivered = result.unwrap();
        assert_eq!(delivered.ok, judged.is_none());
        judged.map(|output| {
            assert_eq!(output, older(answer).output, "what its peer sent is kept");
            delivered.output
        })
    }

    #[test]
    fn a_pattern_matches_the_whole_answer_whatever_its_letter_case() {
        assert_eq!(fails("done", "done"), None);
        assert_eq!(fails("DONE", "\nDone \n"), None);
        assert_eq!(fails("*DÉJÀ*", "All of it, déjà vu"), None);
        // Without any *, only the whole answer matches.
        assert!(fails("done", "All done").is_some());
        assert!(fails("done", "done, all of it").is_some());
        assert!(fails("done*", "All done").is_some());
        // *word* finds it in the middle of an answer of several lines.
        let answer = "I looked at both.\n\nThe calendars are Synced now.\nNothing is left.";
        assert_eq!(fails("*synced*", answer), None);
        assert_eq!(fails("i*looked*left.", answer), None);
        assert!(fails("*failed*", answer).is_some());
    }

    #[test]
    fn letters_of_one_uppercase_match_whichever_lowercase_the_answer_has() {
        for (pattern, answer) in [
            ("ΟΣ", "ος"),
            ("ος", "ΟΣ"),
            ("*οσ*", "Ο συγχρονισμός: ΟΣ, ος."),
            ("STRASSE", "straße"),
            ("ẞ", "ß"),
            ("İ", "i\u{307}"),
        ] {
            assert_eq!(fails(pattern, answer), None, "{pattern} is {answer}");
        }
        // A dotless ı isn't an i in another case.
        assert!(fails("ı", "i").is_some());
        assert_eq!(fails("ı", "ı"), None);
    }

    #[test]
    fn every_character_but_the_star_stands_for_itself() {
        for (pattern, matching, other) in [
            ("a.c", "a.c", "abc"),
            ("a?c", "a?c", "abc"),
            ("[ab]", "[ab]", "a"),
            ("a+", "a+", "aa"),
            ("(x|y)", "(x|y)", "x"),
            ("^ok$", "^ok$", "ok"),
            (r"\d", r"\d", "5"),
        ] {
            assert_eq!(fails(pattern, matching), None, "{pattern}");
            assert!(fails(pattern, other).is_some(), "{pattern} isn't {other}");
        }
        assert_eq!(fails("*[done]?*", "It is [DONE]? Yes."), None);
    }

    #[test]
    fn a_mismatch_names_the_pattern_then_gives_the_answer_redacted_and_cut() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let why = fails("*synced*", &format!("I can't: {token} is refused.")).unwrap();
        assert!(
            why.starts_with("Its answer doesn't match expect=*synced*\n\nIts answer:\n\nI can't: "),
            "{why}"
        );
        assert!(!why.contains(&token), "{why}");
        // Not its peer's summary, which isn't the model's.
        assert!(!why.contains("**Model**"), "{why}");

        let long = fails("*synced*", &"no ".repeat(MAX_DEP_CHARS)).unwrap();
        assert!(long.ends_with("[... truncated]"), "it is cut");
        assert!(long.chars().count() < MAX_DEP_CHARS + 200);
    }

    #[test]
    fn an_empty_answer_never_matches() {
        for pattern in ["*done*", "*"] {
            for answer in ["", " \n\n "] {
                assert_eq!(
                    fails(pattern, answer).unwrap(),
                    format!("Its answer is empty: it doesn't match expect={pattern}")
                );
            }
        }
        // A step that expects nothing may answer nothing.
        let (result, judged) = judge(&step("sync @w1:app Sync it"), false, Ok(older("")));
        assert!(result.unwrap().ok && judged.is_none());
    }

    #[test]
    fn a_last_line_not_done_fails_the_step_and_the_same_words_earlier_do_not() {
        let any = step("sync @w1:app Sync it");
        let why = |answer: &str| {
            let (result, judged) = judge(&any, false, Ok(older(answer)));
            judged.map(|_| result.unwrap().output)
        };
        assert_eq!(
            why("I tried twice.\nNOT DONE: the calendar tool is signed out\n\n").as_deref(),
            Some("Not done: the calendar tool is signed out")
        );
        assert_eq!(
            why("NOT DONE:").as_deref(),
            Some("Not done: its model didn't say why")
        );
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let said = why(&format!("NOT DONE: {token} is refused")).unwrap();
        assert!(!said.contains(&token), "{said}");

        for done in [
            "NOT DONE: at first.\nThen I signed in, and it is synced.",
            "I would have said NOT DONE: but it is synced.",
            "Not done: this line isn't in the words it was told",
            // An answer that repeats its task isn't one that couldn't do it.
            NOT_DONE_NOTE,
        ] {
            assert_eq!(why(done), None, "{done}");
        }
        // It says so whatever the step expects.
        assert_eq!(
            fails("*synced*", "Not all is synced.\nNOT DONE: no access").as_deref(),
            Some("Not done: no access")
        );
    }

    #[test]
    fn what_a_peer_writes_around_the_answer_is_not_judged() {
        let answer = "The calendar is away.\nNOT DONE: no access";
        let before = "The first try.\n\nAttempt 2 of 2, after checks failed: test\n\n";
        let mut delivered = Delivered {
            ok: true,
            output: format!("{before}{answer}\n\nA secret was removed.\n\n---\n**Model** `m`\n"),
            answer: Some(before.len()..before.len() + answer.len()),
            ..Delivered::default()
        };
        let any = step("sync @w1:app Sync it");
        let judged = |delivered: &Delivered| {
            let (result, judged) = judge(&any, false, Ok(delivered.clone()));
            judged.map(|_| result.unwrap().output)
        };
        assert_eq!(judged(&delivered).as_deref(), Some("Not done: no access"));
        // A place that isn't in the output is ignored.
        delivered.answer = Some(5..usize::MAX);
        assert_eq!(judged(&delivered), None);

        // The files it changed in a folder without worktrees follow the answer.
        let changed = "\n\n---\n**Files changed in the workspace (1):**\n- added `NOT DONE:`\n";
        assert_eq!(
            judged(&older(&format!("{answer}{changed}"))).as_deref(),
            Some("Not done: no access")
        );
        assert_eq!(fails("synced", &format!("Synced{changed}")), None);
    }

    #[test]
    fn a_failure_without_evidence_is_judged_only_on_a_marked_line_not_done() {
        let said = "NOT DONE: both sides rewrote it";
        let left = "\n\nconflict markers are left in `a.rs`";
        let failed = |said: &str, marked: bool| Delivered {
            output: format!("{said}{left}"),
            answer: marked.then_some(0..said.len()),
            ..Delivered::default()
        };
        let step = step("fix @w1:app expect=*fixed* Fix it");
        let (result, judged) = judge(&step, false, Ok(failed(said, true)));
        let delivered = result.unwrap();
        assert!(!delivered.ok);
        assert_eq!(
            delivered.output,
            format!("Not done: both sides rewrote it{left}")
        );
        assert_eq!(judged, Some(format!("{said}{left}")));

        // Any other failure stays its peer's words, whatever the step expects.
        for other in [failed(said, false), failed("It broke", true)] {
            let output = other.output.clone();
            let (result, judged) = judge(&step, false, Ok(other));
            assert_eq!((result.unwrap().output, judged), (output, None));
        }
    }

    #[test]
    fn an_answer_its_peer_marked_is_judged_whole_whatever_it_looks_like() {
        let answer = "NOT DONE: at first.\n\n---\n**Files changed in the workspace (1):**\n\
                      - added `synced.txt`";
        let delivered = Delivered {
            ok: true,
            output: format!("{answer}\n\n---\n**Model** `m`\n"),
            answer: Some(0..answer.len()),
            ..Delivered::default()
        };
        for line in ["Sync it", "expect=*synced.txt* Sync it"] {
            let step = step(&format!("sync @w1:app {line}"));
            assert_eq!(judge(&step, false, Ok(delivered.clone())).1, None, "{line}");
        }
    }

    #[test]
    fn an_older_peers_last_attempt_alone_is_held_to_what_the_step_expects() {
        let key = iroh::SecretKey::generate().public();
        let judged = |pattern: &str, attempts: u32, output: &str| {
            let mut evidence = Evidence::new(EvidenceKind::Task, "w1", key, key, 1);
            evidence.attempts = attempts;
            let delivered = Delivered {
                evidence: Some(evidence),
                verified: true,
                ..older(output)
            };
            let step = step(&format!("sync @w1:app expect={pattern} Sync it"));
            let (result, judged) = judge(&step, false, Ok(delivered));
            judged.map(|_| result.unwrap().output)
        };
        let two = "All synced\n\nAttempt 2 of 2, after these checks failed: test\n\nIt is away";
        let why = judged("*synced*", 2, two).unwrap();
        assert!(why.ends_with("Its answer:\n\nIt is away"), "{why}");
        assert_eq!(judged("it*away", 2, two), None);
        let past = format!(
            "Stopped\n\nAttempt 1 of 1, {}, after its limit\n\nSynced",
            crate::agent::PAST_LIMIT
        );
        assert_eq!(judged("synced", 1, &past), None);

        // More or fewer attempts than its signed record says: which answer is the last isn't
        // sure, so none matches, but its last line still says that it isn't done.
        for (attempts, output) in [(1, two), (3, two), (2, "All synced")] {
            let why = judged("*", attempts, output).unwrap();
            assert!(why.contains("can't be checked: upgrade Proofkin"), "{why}");
        }
        assert_eq!(
            judged("*", 3, "Away\nNOT DONE: no access").as_deref(),
            Some("Not done: no access")
        );
    }

    #[test]
    fn only_a_model_step_whose_model_answered_is_judged() {
        let not_done = || older("NOT DONE: no access");
        let model = step("sync @w1:app expect=synced Sync it");
        let unjudged = |step: &Step, remade: bool, delivered: Delivered| {
            let (result, judged) = judge(step, remade, Ok(delivered.clone()));
            assert_eq!(result.unwrap(), delivered);
            assert_eq!(judged, None);
        };
        for line in [
            "lead team @w1:app Do it",
            "ask @workiq What changed?",
            "ok approve @w1 Fine?",
        ] {
            unjudged(&step(line), false, not_done());
        }
        // Refused, or stopped before it answered.
        let refused = Delivered {
            ok: false,
            refused: true,
            ..not_done()
        };
        unjudged(&model, false, refused);
        let key = iroh::SecretKey::generate().public();
        let checks_failed = Delivered {
            ok: false,
            evidence: Some(Evidence::new(EvidenceKind::Task, "w1", key, key, 1)),
            verified: true,
            ..not_done()
        };
        let stopped = Delivered {
            stopped: Some("w1 stopped before it finished the task".to_owned()),
            ..checks_failed.clone()
        };
        unjudged(&model, false, stopped.clone());
        // Only its checks stopped, as its peer says where its answer is: one that did its work
        // still goes on elsewhere, and one that didn't goes nowhere.
        let answered = |answer: &str| Delivered {
            output: answer.to_owned(),
            answer: Some(0..answer.len()),
            ..stopped.clone()
        };
        unjudged(&model, false, answered("Synced"));
        let (result, judged) = judge(&model, false, Ok(answered("It is away")));
        assert!(judged.is_some());
        assert_eq!(result.unwrap().stopped, None);
        // One whose checks failed too says why itself.
        let (result, judged) = judge(&model, false, Ok(checks_failed));
        assert!(judged.is_some());
        assert_eq!(result.unwrap().output, "Not done: no access");

        // Its kept work committed again without its model: there is no new answer.
        let kept = older(KEPT_WORK_COMMITTED);
        unjudged(&model, true, kept.clone());
        assert!(judge(&model, false, Ok(kept)).1.is_some());
    }

    #[test]
    fn a_step_made_again_from_kept_work_isnt_held_to_what_it_expects_but_may_say_not_done() {
        let step = step("fix @w1:app expect=*parser-fixed* Fix the parser");
        let resolved = older("Resolved the conflict in src/a.rs");
        let (result, judged) = judge(&step, true, Ok(resolved.clone()));
        assert_eq!((result.unwrap(), judged), (resolved.clone(), None));
        assert!(judge(&step, false, Ok(resolved)).1.is_some());

        let (result, judged) = judge(&step, true, Ok(older("NOT DONE: both sides moved it")));
        assert!(judged.is_some());
        assert_eq!(result.unwrap().output, "Not done: both sides moved it");
    }
}
