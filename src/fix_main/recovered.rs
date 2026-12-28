//! Fix main first stands down when main has recovered (#2617). Before the triage calls a failure
//! on the default branch real, and again right before the boss drafts its plan, it reads the
//! completed runs of the failed run's workflow on that branch ([`Intake::main_now`]). If the
//! newest of them on a commit that comes after the failing one in the branch's history passed,
//! main has recovered: the boss closes the issue as **recovered**, naming that run and its
//! commit, drafts no plan and holds no merge (see [`Verdict::Recovered`]). It does so whoever
//! re-ran the failed run, and whatever attempt it was at when the boss took the issue.
//!
//! "Newer" is by the branch's history, not by when a run ended: a re-run of a run on an older
//! commit may end after the runs on the commits that came after it (#2610). Runs still in
//! progress, or cancelled, say nothing of main; but an issue that joined another's plan waits for
//! the one that tries that plan's fix (see [`super::merged_fix`]). "The last pass" the boss names
//! is the newest passing run of the workflow on the branch.

use std::collections::BTreeMap;

use anyhow::{Context, Result};

use super::github::Run;
use super::{Intake, Source, Verdict, commit, short};

/// The most commits a read compares with the failing commit, to find the newest run on one that
/// comes after it.
const MAX_COMPARES: usize = 10;

/// What the completed runs of a failed run's workflow on the default branch say of main now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MainNow {
    /// The run main fails on: the issue's, or the newest run on a commit after it, when that one
    /// failed too.
    pub(super) failed: Run,
    /// The newest run on a commit after the issue's failing commit that passed or failed: passed,
    /// main has recovered.
    pub(super) newer: Option<Run>,
    /// The last pass: the newest run that passed, before [`MainNow::failed`] unless main has
    /// recovered.
    pub(super) last_pass: Option<Run>,
    /// A run GitHub started after the issue's, on its commit or on one that doesn't come after
    /// it, that passed: the failing tests passed without a change.
    pub(super) passed_again: Option<Run>,
}

impl MainNow {
    /// The run that shows main recovered, if one does.
    pub(super) fn recovered(&self) -> Option<&Run> {
        self.newer.as_ref().filter(|run| run.passed())
    }
}

/// The runs among `runs` that may show main recovered since `failed`, newest first: those that
/// passed or failed, on another commit, that GitHub started after it. GitHub numbers runs as it
/// starts them, so a run on a commit after the failing one has a larger id, whenever it ended.
fn candidates<'a>(failed: &Run, runs: &'a [Run]) -> Vec<&'a Run> {
    let mut candidates: Vec<&Run> = runs
        .iter()
        .filter(|run| run.id > failed.id && (run.passed() || run.failed()))
        .filter(|run| !run.head_sha.eq_ignore_ascii_case(&failed.head_sha))
        .collect();
    candidates.sort_by_key(|run| std::cmp::Reverse(run.id));
    candidates
}

/// What `runs`, the completed runs of `failed`'s workflow on its branch, say of main, given
/// `after`: for each commit of a run among them compared with `failed`'s (in lower case),
/// whether it comes after it in the branch's history.
pub(super) fn judge(failed: &Run, runs: &[Run], after: &BTreeMap<String, bool>) -> MainNow {
    let later = |run: &Run| after.get(&run.head_sha.to_ascii_lowercase()).copied();
    let newer = candidates(failed, runs)
        .into_iter()
        .find(|run| later(run) == Some(true))
        .cloned();
    let (failing, last_pass) = match &newer {
        Some(run) if run.passed() => (failed.clone(), Some(run.clone())),
        newer => {
            let failing = newer.clone().unwrap_or_else(|| failed.clone());
            let last_pass = runs
                .iter()
                .filter(|run| run.id < failing.id && run.passed())
                .max_by_key(|run| run.id)
                .cloned();
            (failing, last_pass)
        }
    };
    let passed_again = runs
        .iter()
        .filter(|run| run.id > failed.id && run.passed())
        .filter(|run| {
            run.head_sha.eq_ignore_ascii_case(&failed.head_sha) || later(run) == Some(false)
        })
        .max_by_key(|run| run.id)
        .cloned();
    MainNow {
        failed: failing,
        newer,
        last_pass,
        passed_again,
    }
}

/// Why main has recovered since `failed`, the run an issue is about: `passed`, a run on a commit
/// after it, passed.
pub(super) fn recovered_answer(failed: &Run, passed: &Run) -> String {
    format!(
        "[run {}]({}) failed on commit {} (attempt {}), but a newer run of the {} workflow on {}, \
         [run {}]({}), passed on commit {}, which comes after it",
        failed.id,
        failed.url,
        short(&failed.head_sha),
        failed.attempt,
        failed.workflow,
        failed.branch,
        passed.id,
        passed.url,
        short(&passed.head_sha),
    )
}

impl Intake<'_> {
    /// What main says now of `failed`, a failed run of `repo` on its default branch (see
    /// [`judge`]): the completed runs of its workflow on that branch, and whether the commits of
    /// the newest that GitHub started after it come after its commit, newest first, until one
    /// does (at most [`MAX_COMPARES`] commits).
    pub(super) async fn main_now(&self, repo: &str, failed: &Run) -> Result<MainNow> {
        let runs = self.gh.runs_like(repo, failed).await.with_context(|| {
            format!(
                "reading the runs of {repo}'s {} workflow on {}",
                failed.workflow, failed.branch
            )
        })?;
        let mut after = BTreeMap::new();
        for run in candidates(failed, &runs) {
            let sha = run.head_sha.to_ascii_lowercase();
            if after.contains_key(&sha) {
                continue;
            }
            if after.len() >= MAX_COMPARES {
                break;
            }
            let later = self
                .gh
                .comes_after(repo, &failed.head_sha, &sha)
                .await
                .with_context(|| {
                    format!(
                        "comparing commits {} and {} of {repo}",
                        short(&failed.head_sha),
                        short(&sha)
                    )
                })?;
            after.insert(sha, later);
            if later {
                break;
            }
        }
        Ok(judge(failed, &runs, &after))
    }

    /// Reads main again right before the plan of real issue `number` of `repo`: whether main is
    /// still failing. Recovered, the boss stands down (see [`Intake::stand_down`]). Still
    /// failing, the issue's facts name the run it fails on and the last pass, as they are now.
    /// While it waits for run `awaited`, which tries a merged fix (see [`super::merged_fix`]),
    /// only that run or one GitHub started later shows main recovered: an older pass doesn't say
    /// how the followed work ends.
    pub(super) async fn still_failing(
        &mut self,
        repo: &str,
        number: u64,
        awaited: Option<u64>,
    ) -> Result<bool> {
        let Some(taken) = self.taken(repo, number) else {
            return Ok(false);
        };
        let (Source::Workflow { run: id } | Source::Person { run: Some(id), .. }) = taken.source
        else {
            return Ok(true);
        };
        let run = self.gh.run(repo, id).await?;
        let now = self.main_now(repo, &run).await?;
        if let Some(passed) = now.recovered() {
            // The awaited run itself may have passed since it was read.
            if awaited.is_some_and(|awaited| passed.id < awaited) {
                return Ok(true);
            }
            let answer = recovered_answer(&run, passed);
            self.stand_down(repo, number, answer, passed)?;
            self.tell_verdict(repo, number, Verdict::Recovered).await?;
            return Ok(false);
        }
        let mut facts = taken.facts.unwrap_or_default();
        let passed = now.last_pass.as_ref().and_then(|r| commit(&r.head_sha));
        if facts.run != Some(now.failed.id) || facts.passed != passed {
            self.read_break(repo, &now, &mut facts).await;
            self.change(repo, number, |t| t.facts = Some(facts))?;
        }
        Ok(true)
    }

    /// Keeps that main recovered for issue `number` of `repo`, as `answer` says, `passed` the
    /// run that shows it: the issue is recovered, so it holds no merge from now on and gets no
    /// plan, and its verdict is to be told (see [`Intake::tell_verdict`]).
    pub(super) fn stand_down(
        &mut self,
        repo: &str,
        number: u64,
        answer: String,
        passed: &Run,
    ) -> Result<()> {
        let passed = commit(&passed.head_sha);
        self.change(repo, number, |t| {
            t.verdict = Some(Verdict::Recovered);
            t.answer = Some(answer);
            t.told = false;
            t.real_ms = None;
            t.facts.get_or_insert_default().passed = passed;
        })
    }

    /// Closes issue `number` of `repo`, recovered or GitHub's (or a slow runner's) failure
    /// (closed already is as good), and keeps it closed.
    pub(super) async fn close_recovered(&mut self, repo: &str, number: u64) -> Result<()> {
        self.gh.close_issue(repo, number).await?;
        self.change(repo, number, |t| t.open = false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "0000000000000000000000000000000000000000";
    const GOOD: &str = "1111111111111111111111111111111111111111";
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const C: &str = "cccccccccccccccccccccccccccccccccccccccc";

    fn run(id: u64, sha: &str, conclusion: &str) -> Run {
        Run {
            id,
            workflow_id: 5,
            workflow: "ux".into(),
            event: "push".into(),
            branch: "main".into(),
            head_sha: sha.into(),
            status: "completed".into(),
            conclusion: Some(conclusion.into()),
            attempt: 1,
            url: format!("https://github.com/acme/app/actions/runs/{id}"),
        }
    }

    fn order(after: &[&str], before: &[&str]) -> BTreeMap<String, bool> {
        let mut order = BTreeMap::new();
        order.extend(after.iter().map(|sha| ((*sha).to_owned(), true)));
        order.extend(before.iter().map(|sha| ((*sha).to_owned(), false)));
        order
    }

    /// #2610: the UX check's run on A failed on attempt 2, and ended after the runs on B and C,
    /// later commits, had passed. The newest of those, C's, shows main recovered, whether A's
    /// run was re-run or not, and it is the last pass.
    #[test]
    fn a_passing_run_on_a_later_commit_shows_main_recovered_whoever_reran_the_failure() {
        for attempt in [1, 2] {
            let mut failed = run(100, A, "failure");
            failed.attempt = attempt;
            let runs = [
                run(102, C, "success"),
                run(101, B, "success"),
                failed.clone(),
                run(90, GOOD, "success"),
            ];
            let now = judge(&failed, &runs, &order(&[C], &[]));
            assert_eq!(
                now.recovered().map(|r| r.id),
                Some(102),
                "attempt {attempt}"
            );
            assert_eq!(now.last_pass.as_ref().map(|r| r.id), Some(102));
            assert_eq!(now.failed.id, 100);
            let answer = recovered_answer(&failed, now.recovered().unwrap());
            assert_eq!(
                answer,
                format!(
                    "[run 100](https://github.com/acme/app/actions/runs/100) failed on commit \
                     aaaaaaaaaaaa (attempt {attempt}), but a newer run of the ux workflow on \
                     main, [run 102](https://github.com/acme/app/actions/runs/102), passed on \
                     commit cccccccccccc, which comes after it"
                )
            );
        }
    }

    /// The newest run on a later commit that failed keeps main failing, on that run, though an
    /// older one between passed; a passing run on the failing commit, or on one that doesn't
    /// come after it, shows no recovery. Cancelled or skipped runs say nothing. (GitHub lists
    /// completed runs only: one still in progress isn't among them.)
    #[test]
    fn a_later_run_that_failed_or_a_cancelled_one_keeps_main_failing() {
        let failed = run(100, A, "failure");
        let still = [
            (
                vec![run(110, C, "failure"), run(105, B, "success")],
                order(&[C], &[]),
            ),
            (vec![run(110, C, "cancelled")], order(&[C], &[])),
            (vec![run(110, C, "skipped")], order(&[C], &[])),
            (vec![run(110, A, "success")], order(&[], &[])),
            (vec![run(110, GOOD, "success")], order(&[], &[GOOD])),
            (vec![run(110, B, "success")], order(&[], &[])),
        ];
        for (mut runs, after) in still {
            runs.extend([failed.clone(), run(90, GOOD, "success")]);
            let now = judge(&failed, &runs, &after);
            assert_eq!(now.recovered(), None, "{runs:?}");
        }
        let runs = [
            run(110, C, "failure"),
            run(105, B, "success"),
            failed.clone(),
        ];
        let now = judge(&failed, &runs, &order(&[C], &[]));
        assert_eq!(now.failed.id, 110, "main fails on the newest run now");
        assert_eq!(now.passed_again, None, "B's pass shows no flaky test");
    }

    /// The last pass named is the newest passing run of the workflow: B's, after the failing
    /// commit A, while main fails again on C; and without a later run, the newest before A,
    /// not an older one. A pass on A itself, or on an earlier commit, started after the failure,
    /// is the failing tests passing again.
    #[test]
    fn the_last_pass_is_the_newest_passing_run() {
        let failed = run(100, A, "failure");
        let runs = [
            run(120, C, "failure"),
            run(110, B, "success"),
            failed.clone(),
            run(90, GOOD, "success"),
            run(80, OLD, "success"),
        ];
        let now = judge(&failed, &runs, &order(&[C], &[]));
        assert_eq!(now.last_pass.as_ref().map(|r| r.id), Some(110));
        assert_eq!(now.failed.head_sha, C);

        let runs = [
            failed.clone(),
            run(90, GOOD, "success"),
            run(80, OLD, "success"),
        ];
        let now = judge(&failed, &runs, &BTreeMap::new());
        assert_eq!(
            now.last_pass.as_ref().map(|r| r.head_sha.as_str()),
            Some(GOOD)
        );
        assert_eq!(now.failed.id, 100);

        for (again, after) in [(A, order(&[], &[])), (GOOD, order(&[], &[GOOD]))] {
            let runs = [run(110, again, "success"), failed.clone()];
            let now = judge(&failed, &runs, &after);
            assert_eq!(now.passed_again.as_ref().map(|r| r.id), Some(110));
            assert_eq!(now.recovered(), None);
        }
    }
}
