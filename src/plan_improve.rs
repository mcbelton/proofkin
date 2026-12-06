//! Improving a plan with a model (README, "Improving a workflow"): the profile's own model
//! reads a plan, what this agent may use ([`Available`]) and, for a plan that ran, how its
//! last run went (each step's state, checks and timings, never its output), and suggests
//! changes to it, a step at a time: steps added, removed or written again. Each suggestion
//! is checked against the plan (the step it names, and a line that reads as that step in
//! it); while some don't fit, the model gets the problems and answers again, at most
//! [`TRIES`] tries in all, in the factory's drafting loop ([`crate::factory::draft`]):
//! read-only, in an empty folder, with no tools. Suggestions are data: improving changes
//! nothing, and the owner accepts or rejects each one in the web UI.

use std::collections::BTreeSet;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::boundary::{guard, wrap};
use crate::factory::draft::{DraftModel, Reading, ask_until};
use crate::llm::{Executor, Provider};
use crate::plan::{FORMAT, Plan, StepState};
use crate::plan_draft::{Available, TRIES};
use crate::runs::RunRecord;
use crate::team::{clip, one_line, written_plan};

/// The longest plan that can be improved, in bytes.
pub const MAX_PLAN: usize = 64 * 1024;
/// The most suggestions an answer may make.
pub const MAX_SUGGESTIONS: usize = 12;
/// The most saved runs read to find a plan's last run.
const MAX_RUNS_READ: usize = 50;

/// What the owner asks for, as the web UI takes it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Ask {
    /// The plan to improve.
    #[serde(default)]
    pub plan: String,
    /// A saved run of the plan whose results and timings the model reads (none: the newest
    /// saved run of this very plan, if there is one).
    #[serde(default)]
    pub run: Option<String>,
    /// The provider whose model suggests (default: the first the profile is signed in to).
    #[serde(default)]
    pub provider: Option<Provider>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

impl Ask {
    /// Why the plan can't be improved, if it can't: it is empty, too long, or doesn't read as
    /// a plan (with each `{{var}}` read as its name).
    pub fn validate(&self) -> Result<()> {
        let plan = self.plan.trim();
        if plan.is_empty() {
            bail!("the plan is empty: write or draft one first");
        }
        if plan.len() > MAX_PLAN {
            bail!("the plan is over {} KiB", MAX_PLAN / 1024);
        }
        Plan::parse(&with_names(plan))
            .map_err(|e| anyhow!("the plan doesn't read as a plan; fix it first: {e:#}"))?;
        Ok(())
    }
}

/// What a suggestion does to its step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Add,
    Remove,
    Change,
}

/// A change the model suggests: a step to add (its `line`, with any indented text under
/// it), to remove, or to write again as `line`; and why, in a sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    pub kind: Kind,
    pub step: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub line: String,
    #[serde(default)]
    pub why: String,
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    suggestions: Vec<Suggestion>,
}

/// What the model suggested, which run it read, and which model, effort and tries it took.
/// `left_out` says why suggestions that still didn't fit after the last try were dropped.
#[derive(Debug, Clone, Serialize)]
pub struct Improved {
    pub suggestions: Vec<Suggestion>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<String>,
    pub run: Option<String>,
    pub provider: Provider,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub tries: u32,
}

/// `text` with each `{{var}}` written as its name, so a playbook's plan reads as a plan.
fn with_names(text: &str) -> String {
    let mut out = text.to_owned();
    for (var, _) in crate::playbooks::variables_in("", text) {
        out = out.replace(&format!("{{{{{var}}}}}"), &var);
    }
    out
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The lines of step `id` in `lines`: its line and the text indented under it.
fn step_lines(lines: &[&str], id: &str) -> Option<(usize, usize)> {
    let mut n = 0;
    while n < lines.len() {
        let line = lines[n].trim();
        if line.is_empty() || line.starts_with("//") {
            n += 1;
            continue;
        }
        let (mut end, mut last) = (n + 1, n);
        while end < lines.len() {
            let l = lines[end];
            if l.trim().is_empty() {
                end += 1;
            } else if indent(l) > indent(lines[n]) {
                last = end;
                end += 1;
            } else {
                break;
            }
        }
        if line.split_whitespace().next() == Some(id) {
            return Some((n, last + 1));
        }
        n = end;
    }
    None
}

/// Plan `text` with step `id` written as `line` (none: removed); a step it doesn't have is
/// added at the end.
pub fn with_step(text: &str, id: &str, line: Option<&str>) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let new: Vec<&str> = line.map(|l| l.lines().collect()).unwrap_or_default();
    let (start, end) = step_lines(&lines, id).unwrap_or((lines.len(), lines.len()));
    let mut text = [&lines[..start], &new[..], &lines[end..]]
        .concat()
        .join("\n");
    text.push('\n');
    text
}

/// Why `line` isn't one step's line for step `id`, if it isn't.
fn line_problem(line: &str, id: &str) -> Option<String> {
    let lines: Vec<&str> = line.lines().filter(|l| !l.trim().is_empty()).collect();
    let Some(first) = lines.first() else {
        return Some("it has no line: give the step's whole line".into());
    };
    let token = first.split_whitespace().next().unwrap_or_default();
    if token != id {
        return Some(format!(
            "its line starts with {token:?}: a step's line starts with its id, {id}"
        ));
    }
    if lines[1..].iter().any(|l| indent(l) <= indent(first)) {
        return Some("its line holds more than one step: give one step's line".into());
    }
    None
}

/// The problems of each suggestion for plan `text`, by index: a step it names that the plan
/// has (to add) or hasn't (to remove or change), a step named twice, and a line that isn't
/// that step's or doesn't read as a step in the plan. Each suggestion is checked on its
/// own, as the owner accepts each on its own.
pub fn problems(text: &str, suggestions: &[Suggestion]) -> Vec<(usize, String)> {
    let plan = with_names(text);
    let ids: BTreeSet<String> = Plan::parse(&plan)
        .map(|p| p.steps.into_iter().map(|s| s.id).collect())
        .unwrap_or_default();
    let mut named = BTreeSet::new();
    let mut found = Vec::new();
    for (at, s) in suggestions.iter().enumerate() {
        let mut problem = |message: String| found.push((at, message));
        let step = s.step.trim();
        if step.is_empty() {
            problem("it names no step".into());
            continue;
        }
        if !named.insert(step.to_owned()) {
            problem(format!(
                "step {step} has another suggestion: make one per step"
            ));
            continue;
        }
        if s.why.trim().is_empty() {
            problem(format!("the suggestion for {step} doesn't say why"));
        }
        let exists = ids.contains(step);
        if s.kind == Kind::Add && exists {
            problem(format!("step {step} is in the plan already: pick a new id"));
        } else if s.kind != Kind::Add && !exists {
            problem(format!("the plan has no step {step}"));
            continue;
        }
        if s.kind == Kind::Remove {
            continue;
        }
        let line = with_names(&s.line);
        if let Some(why) = line_problem(&line, step) {
            problem(format!("the suggestion for {step}: {why}"));
            continue;
        }
        if let Err(e) = Plan::parse(&with_step(&plan, step, Some(&line))) {
            problem(format!(
                "the plan with the suggested line for {step} doesn't read as a plan: {}",
                one_line(&format!("{e:#}"))
            ));
        }
    }
    found
}

/// How run `run` went, for the model: when it ran, and each step's state, peer, model,
/// attempts, checks and when it finished; never its output.
pub fn run_text(run: &RunRecord) -> String {
    let took = run.finished_unix.saturating_sub(run.started_unix);
    let mut text = format!("Run {} took {}.\n", run.id, seconds(took));
    for record in &run.steps {
        let id = &record.step.id;
        let (state, peer, model, evidence, error) = match &record.state {
            StepState::Done {
                peer,
                evidence,
                model,
                ..
            } => ("done", Some(peer.as_str()), model, evidence, None),
            StepState::Failed {
                peer,
                error,
                evidence,
                model,
                ..
            } => ("failed", peer.as_deref(), model, evidence, Some(error)),
            StepState::Skipped { reason } => {
                text += &format!("- {id}: skipped: {}\n", said(reason));
                continue;
            }
            StepState::Cancelled { by, .. } => {
                text += &format!("- {id}: cancelled by {by}\n");
                continue;
            }
            _ => {
                text += &format!("- {id}: didn't finish\n");
                continue;
            }
        };
        text += &format!("- {id}: {state}");
        if let Some(peer) = peer {
            text += &format!(" on {peer}");
        }
        if let Some(model) = model {
            text += &format!(" with {model}");
        }
        if let Some(evidence) = evidence {
            if evidence.attempts > 1 {
                text += &format!(", {} attempts", evidence.attempts);
            }
            if evidence.finished_unix >= run.started_unix {
                let at = evidence.finished_unix - run.started_unix;
                text += &format!(", finished {} after the run started", seconds(at));
            }
            let checks: Vec<String> = evidence
                .checks
                .iter()
                .map(|c| {
                    let passed = if c.passed { "passed" } else { "failed" };
                    format!("{} {passed} in {}", c.name, seconds(c.millis / 1000))
                })
                .collect();
            if !checks.is_empty() {
                text += &format!("; checks: {}", checks.join(", "));
            }
        }
        if let Some(error) = error {
            text += &format!("; error: {}", said(error));
        }
        text.push('\n');
    }
    text
}

fn said(text: &str) -> String {
    clip(&one_line(&crate::redact::redact(text).0), 200)
}

fn seconds(s: u64) -> String {
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min {} s", s / 60, s % 60),
        _ => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

/// The newest run saved in `runs_dir` of plan `text`, as written.
pub fn last_run(runs_dir: &std::path::Path, text: &str) -> Option<RunRecord> {
    RunRecord::list(runs_dir)
        .ok()?
        .into_iter()
        .take(MAX_RUNS_READ)
        .filter_map(|summary| RunRecord::load(runs_dir, &summary.id).ok())
        .find(|run| run.plan_text.trim() == text.trim())
}

/// The prompt that asks the model to improve `plan`, which ran as `run` says if it did,
/// knowing what `available` holds.
pub fn prompt(plan: &str, run: Option<&RunRecord>, available: &Available) -> String {
    let mut text = String::from(
        "You review plans for Proofkin, which runs them: each step is a task for an agent's \
         model, a sign-off, a team step or a pull request, on the peers and folders listed \
         below, and checks prove the work. Suggest changes that make the plan below better. \
         Don't do the work yourself: this folder is empty, and you need nothing from it.\n\n\
         Look for:\n\
         - steps that could run in parallel: an `after` a step doesn't need;\n\
         - missing checks (`verify=`) or reviews of the work;\n\
         - a sign-off (`approve @person`) before a risky step, such as a pull request, a \
         merge, a release or anything that changes what others use;\n\
         - a cheaper model or a lower effort (`model=`, `effort=`) for simple steps;\n\
         - steps that failed, retried or took long in the last run.\n\n\
         Suggest only what helps; an empty list is a fine answer. Write `{{name}}` \
         placeholders as the plan has them.\n\n## How a plan is written\n\n",
    );
    text += FORMAT;
    text += "\n\n## What you may use\n\n";
    text += &wrap("what this agent may use", &available.text());
    text += "\n\n## The plan\n\n";
    text += &wrap("the plan", &crate::redact::redact(plan.trim()).0);
    if let Some(run) = run {
        text += "\n\n## How its last run went\n\n";
        text += &wrap(&format!("run {}", run.id), &run_text(run));
    }
    text += &format!(
        "\n\n## Your answer\n\nAnswer with JSON alone, in one fenced block (```json), with \
         at most {MAX_SUGGESTIONS} suggestions, one per step:\n\n```json\n\
         {{\"suggestions\": [\n  {{\"kind\": \"change\", \"step\": \"build\", \"line\": \
         \"build @peer:folder verify=fmt,clippy Build it\", \"why\": \"One sentence: what \
         it makes better\"}}\n]}}\n```\n\n\
         - `kind` is `add` (a new step: `step` is an id the plan doesn't have), `remove` (a \
         step of the plan: no `line`) or `change` (a step of the plan, written again).\n\
         - `line` is the step's whole line as the plan would have it, starting with its id, \
         with any text under it indented.\n\
         - The owner accepts or rejects each suggestion on its own, so each must make sense \
         by itself.\n"
    );
    guard(&text)
}

/// `base` again, after the model gave `answer`, whose `problems` say why it doesn't fit.
fn again_prompt(base: &str, answer: &str, problems: &str) -> String {
    guard(&format!(
        "{base}\n\n## Your last answer doesn't check out\n\n{}\n\n\
         What is wrong with it: {problems}\n\n\
         Answer again, with that fixed, with the JSON alone in one fenced block (```json).",
        wrap("your last answer", answer)
    ))
}

/// Has `executor`'s chosen model suggest changes to `plan`, which ran as `run` says if it
/// did, for what `available` holds. `progress` hears each try. It changes nothing.
pub(crate) async fn improve(
    executor: &dyn Executor,
    model: DraftModel,
    plan: &str,
    run: Option<&RunRecord>,
    available: &Available,
    progress: &(dyn Fn(String) + Send + Sync),
) -> Result<Improved> {
    let provider = model.provider;
    let base = prompt(plan, run, available);
    let read = |output: &str| {
        let answer = written_plan(output);
        let suggestions = match serde_json::from_str::<Answer>(&answer) {
            Ok(a) => a.suggestions,
            Err(e) => {
                return Reading {
                    written: None,
                    errors: 1,
                    again: again_prompt(
                        &base,
                        &answer,
                        &format!("the answer isn't JSON with suggestions as shown: {e}"),
                    ),
                };
            }
        };
        let mut found = problems(plan, &suggestions);
        if suggestions.len() > MAX_SUGGESTIONS {
            found.push((
                usize::MAX,
                format!("it makes over {MAX_SUGGESTIONS} suggestions: keep the best"),
            ));
        }
        let bad: BTreeSet<usize> = found.iter().map(|(at, _)| *at).collect();
        let messages: Vec<String> = found.into_iter().map(|(_, m)| m).collect();
        let fit = suggestions
            .into_iter()
            .enumerate()
            .filter(|(at, _)| !bad.contains(at))
            .map(|(_, s)| s)
            .take(MAX_SUGGESTIONS)
            .collect::<Vec<_>>();
        Reading {
            errors: messages.len(),
            again: again_prompt(&base, &answer, &messages.join("; ")),
            written: Some((fit, messages)),
        }
    };
    let tried = ask_until(executor, model, &base, "suggestions", &read, progress).await?;
    let Some((suggestions, left_out)) = tried.written else {
        bail!("the model didn't suggest anything in {TRIES} tries: its answers weren't JSON");
    };
    Ok(Improved {
        suggestions,
        left_out,
        run: run.map(|r| r.id.clone()),
        provider,
        model: tried.model,
        effort: tried.effort,
        tries: tried.tries,
    })
}

/// What the activity says of `improved`, which `by` asked for.
pub fn activity(improved: &Improved, by: &str) -> String {
    let model = improved
        .model
        .as_deref()
        .map(|m| format!(" ({m})"))
        .unwrap_or_default();
    let n = improved.suggestions.len();
    let tries = if improved.tries == 1 { "try" } else { "tries" };
    format!(
        "{}'s model{model} suggested {n} change{} to a plan for {by} in {} {tries}; nothing \
         changes until they accept one",
        improved.provider,
        if n == 1 { "" } else { "s" },
        improved.tries,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: &str = "claim: C-1 It works\n\
        build @alice:app verify=test claims=C-1 Build it\n  \
        with care\n\
        docs after build @alice:app Write the docs\n";

    fn suggestion(kind: Kind, step: &str, line: &str) -> Suggestion {
        Suggestion {
            kind,
            step: step.into(),
            line: line.into(),
            why: "It helps".into(),
        }
    }

    #[test]
    fn a_suggestion_must_fit_the_plan_as_one_step_line() {
        let fine = [
            suggestion(Kind::Change, "docs", "docs @alice:app Write the docs"),
            suggestion(Kind::Add, "ok", "ok after build approve @me Ship it?"),
            suggestion(Kind::Remove, "docs", ""),
        ];
        assert_eq!(problems(PLAN, &fine[..2]), vec![]);
        assert_eq!(problems(PLAN, &fine[2..]), vec![]);
        let bad = [
            suggestion(Kind::Change, "ghost", "ghost @alice:app Haunt"),
            suggestion(Kind::Add, "build", "build @alice:app Again"),
            suggestion(Kind::Change, "docs", "other @alice:app Write"),
            suggestion(Kind::Add, "x", "x after nothing @alice:app X"),
            suggestion(Kind::Add, "y", "y @alice:app Y\nz @alice:app Z"),
        ];
        let found: Vec<usize> = problems(PLAN, &bad).into_iter().map(|(at, _)| at).collect();
        assert_eq!(found, vec![0, 1, 2, 3, 4]);
        let twice = [
            suggestion(Kind::Remove, "docs", ""),
            suggestion(Kind::Change, "docs", "docs @alice:app Docs"),
        ];
        assert_eq!(problems(PLAN, &twice).len(), 1);
    }

    #[test]
    fn a_step_is_written_again_with_the_text_under_it() {
        let changed = with_step(PLAN, "build", Some("build @bob:app Build it again"));
        assert!(changed.contains("build @bob:app Build it again\ndocs after build"));
        assert!(!changed.contains("with care"));
        let removed = with_step(PLAN, "docs", None);
        assert!(!removed.contains("docs after"));
        let added = with_step(PLAN, "ok", Some("ok after docs approve @me Ship?"));
        assert!(added.ends_with("Write the docs\nok after docs approve @me Ship?\n"));
        let playbook = "fix @{{peer}}:app Fix {{change}}\n";
        assert_eq!(
            problems(playbook, &[suggestion(Kind::Remove, "fix", "")]),
            vec![]
        );
    }

    #[test]
    fn the_plans_last_run_is_read_with_its_results_and_timings_never_its_output() {
        use crate::check_history::testing::{run, step};
        let dir = tempfile::tempdir().unwrap();
        let mut ran = run(vec![
            step("w1", "app", 100, &[("test", 40, Some(0))]),
            step("w2", "app", 200, &[("lint", 75, Some(1))]),
        ]);
        if let StepState::Done { output, .. } = &mut ran.steps[0].state {
            *output = "the step's own output".into();
        }
        ran.started_unix = 10;
        ran.finished_unix = 230;
        for (id, text) in [
            ("run-1", ran.plan_text.clone()),
            ("run-2", "x @y Other".into()),
        ] {
            let mut saved = ran.clone();
            saved.id = id.into();
            saved.plan_text = text;
            saved.save(dir.path()).unwrap();
        }

        let last = last_run(dir.path(), "s @x do it\n").expect("its run is found");
        assert_eq!(last.id, "run-1", "run-2 ran another plan");
        assert!(last_run(dir.path(), "z @y Never ran").is_none());
        let text = run_text(&last);
        assert_eq!(
            text,
            "Run run-1 took 3 min 40 s.\n\
             - s: done on w1, finished 1 min 30 s after the run started; checks: test passed \
             in 40 s\n\
             - s: failed on w2, finished 3 min 10 s after the run started; checks: lint \
             failed in 1 min 15 s; error: a check failed\n"
        );
        assert!(!text.contains("own output"));
    }
}
