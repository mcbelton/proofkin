//! A step's prompt: the tasks and results of the steps it builds on and the issue it works on,
//! and what a person reads in an approval.

use super::{MAX_DEP_CHARS, MAX_DEP_TASK_CHARS, NamedIssue, Step};

/// A finished step a later one builds on: what it was asked, and what it returned.
#[derive(Debug, Clone, Copy)]
pub struct Earlier<'a> {
    pub id: &'a str,
    pub peer: &'a str,
    /// The step's own words ([`Step::own_text`]).
    pub task: &'a str,
    pub output: &'a str,
    /// Whether its work is in the folder of the step that gets this (`apply=`): its result then
    /// leaves out its commit and branch, which aren't there to find (#5016).
    pub applied: bool,
}

/// What each model step's task ends with (#4569): how its model says that it couldn't do the
/// work, which fails the step (see `answers`). It says nothing of the step's `expect=`.
pub const NOT_DONE_NOTE: &str = "\n\nIf you couldn't do the work this task asks for, end your \
answer with the line `NOT DONE: <why>` (as plain text, without the backticks), and only then.";

/// What the task of a step checked with `e2e` says of it (#5195). Whether `run_check` takes one
/// spec is the worker's to say, in the tool's arguments: its release may not.
const E2E_NOTE: &str = "\n\nThis task is checked with `e2e`, which runs browser tests on the \
worker, outside your sandbox. If you have the `run_check` tool, run check `e2e` with it once you \
have changed the web UI or its browser tests, and fix what your change broke. To run a single \
spec of `e2e/tests`, call that tool with `{\"name\": \"e2e\", \"spec\": \"NAME.spec.mjs\"}`, the \
file's name without its folder, but only if the tool has the argument `spec`. Don't run \
Playwright in your shell: the sandbox blocks the local server its tests open.";

/// What a model step's task says of `checks`, those its worker runs on it: of `e2e`, or nothing.
pub(crate) fn checks_note(checks: &[String]) -> &'static str {
    if checks.iter().any(|check| check == crate::e2e::CHECK) {
        E2E_NOTE
    } else {
        ""
    }
}

/// `text` cut to `max` characters, saying so.
pub(crate) fn cut_text(text: &str, max: usize) -> String {
    let mut cut: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        cut += "\n[... truncated]";
    }
    cut
}

/// The prompt a step runs with: the tasks and results of its prerequisites, then its
/// task. Those (and any knowledge) are external content: other peers or models wrote
/// them, so they are wrapped and the prompt starts with the rule for them.
pub fn step_prompt(step: &Step, deps: &[Earlier]) -> String {
    step_prompt_with(step, deps, "")
}

/// The text of an issue of the plan a step's task gets, as its tracker has it (see
/// [`super::RunContext::issue_texts`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueText {
    /// The issue, as `owner/repo#N`.
    pub issue: String,
    /// The host of its repository: its text stays on managed machines when that repository is
    /// a work one (#2311).
    pub host: String,
    /// Whether the step works on it (`issue=`), rather than naming it in its own words.
    pub works_on: bool,
    /// Whether everyone can read its repository, so its title may go anywhere.
    pub public: bool,
    /// Its title, body and the comments people wrote on it, redacted and cut.
    pub text: String,
}

impl IssueText {
    /// The text of `issue` (`owner/repo#N`) on github.com, which the step works on (`issue=`).
    pub fn works_on(issue: &str, text: &str) -> Self {
        Self {
            issue: issue.to_owned(),
            host: crate::github::default_host().to_owned(),
            works_on: true,
            public: false,
            text: text.to_owned(),
        }
    }
}

/// The issues a step's task gets, for its prompt (see [`step_prompt_with`]): its tracker's
/// text of the issue it works on, then of the other issues of the plan its own words name,
/// each as external content (people wrote them).
pub fn issue_section(step: &Step, texts: &[IssueText]) -> String {
    let mut section = String::new();
    for issue in texts {
        let (what, source) = match (&step.issue, issue.works_on) {
            (Some(NamedIssue::Local(n)), true) => {
                ("The issue this task works on", format!("issue:{n}"))
            }
            (Some(named), true) => ("The issue this task works on", format!("issue:{named}")),
            (None, true) => ("The issue this task works on", "issue".to_owned()),
            (_, false) => (
                "An issue of the plan this task names",
                format!("issue:{}", issue.issue),
            ),
        };
        section += &format!("{what}:\n{}\n", crate::boundary::wrap(&source, &issue.text));
    }
    section
}

/// [`step_prompt`] with `work` in front of the task: the issue the step works on (see
/// [`issue_section`]) and the Microsoft 365 section of what its `workiq=` search found,
/// either or both (empty if none).
pub fn step_prompt_with(step: &Step, deps: &[Earlier], work: &str) -> String {
    if deps.is_empty() && work.is_empty() {
        return crate::boundary::guard(&step.prompt);
    }
    let mut prompt = String::new();
    if !deps.is_empty() {
        prompt += "Results of the earlier steps this task builds on:\n";
    }
    for dep in deps {
        let (id, peer) = (dep.id, dep.peer);
        let output = match dep.applied {
            true => cut_text(&crate::evidence::without_commit(dep.output), MAX_DEP_CHARS),
            false => cut_text(dep.output, MAX_DEP_CHARS),
        };
        // What it was asked, so a review or a follow-up knows what the result answers.
        let text = match dep.task.trim() {
            "" => output,
            task => format!(
                "Its task:\n{}\n\nIts result:\n{output}",
                cut_text(task, MAX_DEP_TASK_CHARS)
            ),
        };
        prompt += &format!(
            "\n### Step {id} (done by {peer})\n{}\n",
            crate::boundary::wrap(&format!("step:{id} peer:{peer}"), &text)
        );
    }
    let applied: Vec<String> = (deps.iter().filter(|dep| dep.applied))
        .map(|dep| format!("`{}`", dep.id))
        .collect();
    if !applied.is_empty() {
        prompt += &format!(
            "\nThe work of step{} {} {}\n",
            if applied.len() == 1 { "" } else { "s" },
            applied.join(", "),
            crate::evidence::APPLIED_HERE
        );
    }
    if !work.is_empty() {
        prompt += &format!("\n{work}");
    }
    prompt += &format!("\n---\nYour task:\n{}", step.prompt);
    crate::boundary::guard(&prompt)
}

/// What a person reads in an approval: the prompt without the rule for models and
/// without the `<external_content>` envelope lines around earlier results.
pub(super) fn approval_text(prompt: &str) -> String {
    let tag = crate::boundary::TAG;
    let (open, close) = (format!("<{tag} source="), format!("</{tag}>"));
    prompt
        .strip_prefix(crate::boundary::DIRECTIVE)
        .unwrap_or(prompt)
        .lines()
        .filter(|l| !l.starts_with(&open) && l.trim_end() != close)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::plan::{Plan, StepState};

    /// Issue #5195: only a task its worker checks with `e2e` is told of that check, and that a
    /// single spec goes to `run_check` where the tool takes one.
    #[test]
    fn only_a_task_checked_with_e2e_is_told_how_to_run_browser_tests() {
        let note = checks_note(&["test".into(), "e2e".into()]);
        for said in [
            "run check `e2e`",
            "only if the tool has the argument `spec`",
        ] {
            assert!(note.contains(said), "{said:?} in {note}");
        }
        assert_eq!(checks_note(&["test".into(), "e2e-smoke".into()]), "");
        assert_eq!(checks_note(&[]), "");
    }

    #[test]
    fn an_approvals_text_has_no_external_content_wrappers() {
        let step = Step {
            prompt: "Approve the facts".into(),
            ..Plan::parse("a @x Approve the facts").unwrap().steps[0].clone()
        };
        let prompt = step_prompt(
            &step,
            &[Earlier {
                id: "find",
                peer: "worker",
                task: "Find the facts",
                output: "the facts\nsecond line",
                applied: false,
            }],
        );
        assert!(prompt.contains("<external_content source="), "{prompt}");
        let text = approval_text(&prompt);
        assert!(!text.contains("external_content"), "{text}");
        assert!(!text.contains("Rule for external content"), "{text}");
        assert!(
            text.contains(
                "### Step find (done by worker)\nIts task:\nFind the facts\n\nIts result:\nthe facts\nsecond line\n"
            ),
            "{text}"
        );
        assert!(text.ends_with("Your task:\nApprove the facts"), "{text}");
    }

    /// A step that works on an issue gets its tracker's text of it in front of its task,
    /// as external content; with earlier steps' results, after them.
    #[test]
    fn a_step_working_on_an_issue_gets_its_text_as_external_content() {
        let plan = Plan::parse("docs @x issue=#12 Document it").unwrap();
        let step = &plan.steps[0];
        let issue = issue_section(
            step,
            &[IssueText::works_on(
                "acme/app#12",
                "acme/app#12 Document the API\n\nEvery endpoint.",
            )],
        );
        let prompt = step_prompt_with(step, &[], &issue);
        assert!(prompt.starts_with(crate::boundary::DIRECTIVE), "{prompt}");
        assert!(
            prompt.contains(
                "The issue this task works on:\n<external_content source=\"issue:12\">\nacme/app#12 Document the API\n\nEvery endpoint.\n</external_content>"
            ),
            "{prompt}"
        );
        assert!(prompt.ends_with("---\nYour task:\nDocument it"), "{prompt}");
        let earlier = Earlier {
            id: "api",
            peer: "w",
            task: "Add the API",
            output: "done",
            applied: false,
        };
        let both = step_prompt_with(step, &[earlier], &issue);
        assert!(
            both.find("### Step api").unwrap() < both.find("The issue this task works on").unwrap(),
            "{both}"
        );
    }

    /// A step gets what each step it waits for was asked (its own words, cut), with
    /// what it returned, inside the same envelope; a task-less one only its result.
    #[test]
    fn a_step_gets_the_tasks_of_the_steps_it_waits_for_with_their_results() {
        let plan =
            Plan::parse("answer @a skill=x Reply: delta\nreview after answer @a Is it right?")
                .unwrap();
        let mut answer = plan.steps[0].clone();
        answer.keep_brief();
        answer.prompt = format!(
            "Follow these instructions:\nbe terse\n---\n{}",
            answer.prompt
        );
        let long = "y".repeat(MAX_DEP_TASK_CHARS + 5);
        let prompt = step_prompt(
            &plan.steps[1],
            &[
                Earlier {
                    id: "answer",
                    peer: "a",
                    task: answer.own_text(),
                    output: "delta",
                    applied: false,
                },
                Earlier {
                    id: "long",
                    peer: "b",
                    task: &long,
                    output: "ok",
                    applied: false,
                },
                Earlier {
                    id: "bare",
                    peer: "c",
                    task: " ",
                    output: "just this",
                    applied: false,
                },
            ],
        );
        assert!(
            prompt.contains(
                "### Step answer (done by a)\n<external_content source=\"step:answer peer:a\">\nIts task:\nReply: delta\n\nIts result:\ndelta\n</external_content>"
            ),
            "{prompt}"
        );
        assert!(
            !prompt.contains("be terse"),
            "its skills stay out: {prompt}"
        );
        assert!(
            prompt.contains(&format!(
                "{}\n[... truncated]\n\nIts result:\nok",
                "y".repeat(MAX_DEP_TASK_CHARS)
            )),
            "{prompt}"
        );
        assert!(
            prompt.contains("peer:c\">\njust this\n</external_content>"),
            "{prompt}"
        );
        assert!(
            prompt.ends_with("---\nYour task:\nIs it right?"),
            "{prompt}"
        );
    }

    /// The commit and branch step `id` of the tests below made.
    fn made(id: &str) -> (String, String) {
        let commit = crate::evidence::sha256_hex(id.as_bytes())[..40].to_owned();
        (commit, format!("p2p/boss/{id}-17"))
    }

    /// The result of step `id`, with the summary its worker puts at its end.
    fn result(id: &str) -> String {
        use crate::evidence::{Evidence, EvidenceKind, GitCommit};
        let key = crate::SecretKey::generate().public();
        let mut evidence = Evidence::new(EvidenceKind::Task, "worker", key, key, 1);
        let (commit, branch) = made(id);
        evidence.git = Some(GitCommit {
            branch,
            base: "b".repeat(40),
            commit: Some(commit),
            files: vec![format!("{id}.rs")],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        let summary = evidence.summary();
        format!("Wrote {id}.\n\n---\nIt has two parts.\n\n---\n**Model** `m` (copilot)\n{summary}")
    }

    /// Step `id` of `plan` done with its work `patch`, built on what `states` has now.
    fn ran(plan: &Plan, states: &mut BTreeMap<String, StepState>, id: &str, patch: &str) {
        let step = plan.steps.iter().find(|s| s.id == id).unwrap();
        let (_, _, from) = crate::plan::fan_in::applied_work(plan, step, states, |_| None).unwrap();
        let state = StepState::Done {
            peer: "w".into(),
            output: result(id),
            evidence: None,
            verified: true,
            patch: Some(patch.into()),
            model: None,
            note: None,
            pull: None,
            built_on: Some(from),
            repo: None,
            handed_on_by: Vec::new(),
        };
        states.insert(id.to_owned(), state);
    }

    /// The whole prompt of the last step of `plan`, whose other steps are done.
    fn prompt_of_last(plan: &str) -> String {
        prompt_of_last_after(plan, &[])
    }

    /// As [`prompt_of_last`], once the steps `again` were done again, in that order.
    fn prompt_of_last_after(plan: &str, again: &[&str]) -> String {
        let plan = Plan::parse(plan).unwrap();
        let (step, earlier) = plan.steps.split_last().unwrap();
        let mut states = BTreeMap::new();
        for done in earlier {
            ran(&plan, &mut states, &done.id, &format!("{} V1", done.id));
        }
        for id in again {
            ran(&plan, &mut states, id, &format!("{id} V2"));
        }
        let results: Vec<String> = step.after.iter().map(|id| result(id)).collect();
        let deps: Vec<Earlier> = (step.after.iter().zip(&results))
            .map(|(id, output)| Earlier {
                id,
                peer: "w",
                task: "Write it",
                output,
                applied: crate::plan::fan_in::holds(&states, step, id),
            })
            .collect();
        step_prompt(step, &deps)
    }

    /// `prompt` has what each step of `ids` said and its model; its commit and branch only if
    /// `named`.
    fn has_results(prompt: &str, ids: &[&str], named: bool) {
        for id in ids {
            let said = format!("Wrote {id}.\n\n---\nIt has two parts.\n\n---\n**Model** `m`");
            assert!(prompt.contains(&said), "{id}: {prompt}");
            let (commit, branch) = made(id);
            assert_eq!(prompt.contains(&commit[..12]), named, "{id}: {prompt}");
            assert_eq!(prompt.contains(&branch), named, "{id}: {prompt}");
        }
    }

    const ORIGINALS: &str = "is in this folder already. The original commits and branches that \
         earlier results name for it are on other machines and aren't needed.";

    /// Issue #5016: a join's prompt, with and without a conflict, says that the work it joins is
    /// in its folder, and names no commit or branch of it.
    #[test]
    fn a_joins_prompt_says_its_work_is_here_and_names_no_commit_or_branch_of_it() {
        let clean = prompt_of_last(
            "core @w:app Write it\ndocs @w:app Write it\n\
             join after core,docs @w:app apply=core,docs Join them",
        );
        has_results(&clean, &["core", "docs"], false);
        let said = format!("\nThe work of steps `core`, `docs` {ORIGINALS}\n\n---\nYour task:\n");
        assert!(clean.contains(&said), "{clean}");

        let conflicted =
            crate::evidence::fan_in_prompt(&clean, "`core.rs`", "core", &["docs"], &[]);
        has_results(&conflicted, &["core", "docs"], false);
        let said = format!(
            "with the work of step `docs` merged onto it. All of that work {ORIGINALS} These \
             files have conflicts, marked `<<<<<<<`, `=======` and `>>>>>>>`: `core.rs`. Resolve \
             each first, keeping both sides' intent, then do the task.\n"
        );
        assert!(conflicted.contains(&said), "{conflicted}");
    }

    /// Issue #5016: so does that of a step that starts from one step's work.
    #[test]
    fn a_step_that_applies_ones_work_is_told_it_is_here_and_names_no_commit_or_branch_of_it() {
        let prompt =
            prompt_of_last("impl @w:app Write it\nreview after impl @w:app apply=impl Check");
        has_results(&prompt, &["impl"], false);
        let said = format!("\nThe work of step `impl` {ORIGINALS}\n");
        assert!(prompt.contains(&said), "{prompt}");
    }

    /// Issue #5016: a step keeps the commit and branch of each result whose work isn't in its
    /// folder. Work that applied work was built on is.
    #[test]
    fn only_results_whose_work_isnt_applied_keep_their_commit_and_branch() {
        let after = prompt_of_last("impl @w:app Write it\nask after impl @w:app What changed?");
        has_results(&after, &["impl"], true);
        assert!(!after.contains("is in this folder already"), "{after}");

        let mixed = prompt_of_last(
            "ground @w:app Write it\ncore after ground @w:app apply=ground Write it\n\
             notes @w:app Write it\nnext after ground,core,notes @w:app apply=core Go on",
        );
        has_results(&mixed, &["ground", "core"], false);
        has_results(&mixed, &["notes"], true);
        let said = format!("\nThe work of steps `ground`, `core` {ORIGINALS}\n");
        assert!(mixed.contains(&said), "{mixed}");
    }

    /// Issue #5016: work that applied work was built on is in the folder only in the version it
    /// was built on. Once a sign-off has it done again, its result keeps its commit and branch,
    /// unless the step applies it too, or applies work built on the new version.
    #[test]
    fn a_result_done_again_since_applied_work_was_built_on_it_keeps_its_commit_and_branch() {
        let plan = |apply: &str| {
            format!(
                "core @w:app Write it\ndocs after core @w:app apply=core Write it\n\
                 ok after core approve @me Is it right?\n\
                 next after core,docs,ok @w:app apply={apply} Go on"
            )
        };
        let docs = format!("\nThe work of step `docs` {ORIGINALS}\n");
        let both = format!("\nThe work of steps `core`, `docs` {ORIGINALS}\n");

        let first = prompt_of_last(&plan("docs"));
        has_results(&first, &["core", "docs"], false);
        assert!(first.contains(&both), "{first}");

        let reworked = prompt_of_last_after(&plan("docs"), &["core"]);
        has_results(&reworked, &["core"], true);
        has_results(&reworked, &["docs"], false);
        assert!(reworked.contains(&docs), "{reworked}");

        for (apply, again) in [("docs,core", &["core"][..]), ("docs", &["core", "docs"])] {
            let prompt = prompt_of_last_after(&plan(apply), again);
            has_results(&prompt, &["core", "docs"], false);
            assert!(prompt.contains(&both), "{prompt}");
        }
    }
}
