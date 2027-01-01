//! A real issue that joined another's plan (one plan per break, see [`super`]) waits for the runs
//! that try that plan's fix (#3851). Once the plan has ended with its pull request merged, main
//! may be fixed already, but the issue's workflow says so only when its run on the merged commit,
//! or on a later one, ends: [`super::recovered`] reads completed runs only. So while the newest
//! such run is queued or in progress, the boss drafts no plan for the issue. Passed, that run
//! shows main recovered, and the issue closes; failed, the issue gets a plan of its own. A plan
//! that ended with nothing merged leaves nothing to wait for.
//!
//! The boss waits for that one run ([`MergedFix::run`]), not for those that later pushes to main
//! start meanwhile: on a busy main there is always a newer one, and the issue would never get
//! its plan. Only when it ends without an answer, cancelled or skipped, does another take its
//! place.
//!
//! The fix is kept with the issue ([`Taken::fix`]), so that later looks, and one after a restart
//! or a draft that failed, wait too.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::github::Run;
use super::{Intake, Source, short};
use crate::runs::RunRecord;
use crate::tracker::{DoneBy, IssueRef, pulls_merged_by};

/// The most commits a look compares with the fix, to find the newest run on one that has it.
const MAX_COMPARES: usize = 10;

/// What the plan an issue joined merged before it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedFix {
    pub plan: u64,
    /// The commits its pull requests merged as.
    pub commits: Vec<String>,
    /// The run on it that the boss waits for, once a look found one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<u64>,
    /// It waits for that run, but the issue doesn't say so yet: GitHub refused the comment, and
    /// the next look tries again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untold: bool,
}

/// What an issue waits for before it gets a plan of its own.
pub(super) enum Awaited {
    /// The record of the plan it joined, which ended a moment ago, or whose run is resumed.
    Record,
    /// A workflow run on a commit that has that plan's fix.
    Run(Run),
}

/// The pull requests, by number and URL, that run `run` of a plan for issue `on` merged, with
/// those of the run that resumed it, which goes on under another id; or, when it merged none,
/// those of a plan that did the issue's work after it ended. What an earlier try merged is no fix
/// of this one: main failed with it. None while the saved runs in `runs_dir` can't say yet: a
/// run is saved a while after its plan left the running ones, `progress_dir` keeps it until
/// then, and one that resumes it may merge more, whatever it merged before.
fn merged_by(
    runs_dir: &Path,
    progress_dir: &Path,
    run: &str,
    on: &IssueRef,
) -> Option<Vec<(u64, String)>> {
    // A run is saved before its progress goes, so its record is read last.
    if crate::resume::still_going(progress_dir, run).is_some() {
        return None;
    }
    let record = RunRecord::load(runs_dir, run).ok();
    let mut merged = record.as_ref().map(pulls_merged_by).unwrap_or_default();
    if let Some(by) = DoneBy::find(runs_dir, std::slice::from_ref(on)) {
        let resumed = by.resumes.as_deref() == Some(run);
        let ended = record.map(|record| record.finished_unix);
        let replaced = merged.is_empty() && ended.is_some_and(|ended| by.finished >= Some(ended));
        if resumed || replaced {
            for pull in by.pulls {
                if !merged.contains(&pull) {
                    merged.push(pull);
                }
            }
        }
    }
    Some(merged)
}

/// Whether `url` is the page of pull request `number` of `repo`.
fn pull_of(url: &str, repo: &str, number: u64) -> bool {
    url.to_ascii_lowercase()
        .ends_with(&format!("/{}/pull/{number}", repo.to_ascii_lowercase()))
}

impl Intake<'_> {
    /// What real issue `number` of `repo` waits for before it gets a plan of its own, if
    /// anything (see the module's docs). A read GitHub fails fails the look, so the next one
    /// tries again and nothing is drafted meanwhile. Read before [`Intake::still_failing`]: a
    /// run that ends between the two then still counts.
    pub(super) async fn awaited(&mut self, repo: &str, number: u64) -> Result<Option<Awaited>> {
        if !self.keep_fix(repo, number).await? {
            return Ok(Some(Awaited::Record));
        }
        Ok(self
            .run_on_fix(repo, number)
            .await?
            .filter(Run::unfinished)
            .map(Awaited::Run))
    }

    /// Once the plan that issue `number` joined has ended, keeps what it merged in `repo` with
    /// the issue, which then waits for that plan no more. False while its record doesn't say
    /// yet.
    async fn keep_fix(&mut self, repo: &str, number: u64) -> Result<bool> {
        let joined = self.taken(repo, number).and_then(|taken| taken.joined);
        let Some((on, plan)) = joined.and_then(|other| {
            let other = self.taken(repo, other).map(|t| (other, t))?;
            let on = IssueRef {
                number: other.0,
                url: other.1.url,
            };
            Some((on, other.1.plan?))
        }) else {
            return Ok(true);
        };
        if self.live(&plan.run) {
            return Ok(true);
        }
        let (runs, progress) = (self.profile.runs_dir(), self.profile.runs_in_progress_dir());
        let run = plan.run.clone();
        let Some(merged) =
            tokio::task::spawn_blocking(move || merged_by(&runs, &progress, &run, &on)).await?
        else {
            return Ok(false);
        };
        let mut commits = Vec::new();
        for (pull, url) in merged {
            if pull_of(&url, repo, pull) {
                commits.extend(
                    self.gh
                        .merged_as(repo, pull)
                        .await
                        .with_context(|| format!("reading which commit {repo}#{pull} merged as"))?,
                );
            }
        }
        self.change(repo, number, |t| {
            t.joined = None;
            if !commits.is_empty() {
                t.fix = Some(MergedFix {
                    plan: plan.plan,
                    commits,
                    run: None,
                    untold: false,
                });
            }
        })?;
        Ok(true)
    }

    /// The run that tries the fix, including its result once it ends: the one the issue
    /// waited for before, unless that one was cancelled, skipped or deleted; else, of the
    /// runs of its workflow that GitHub started after the one it is about, the newest on a commit
    /// that has the fix kept with it. Runs that were cancelled or skipped say nothing.
    pub(super) async fn run_on_fix(&self, repo: &str, number: u64) -> Result<Option<Run>> {
        let Some(taken) = self.taken(repo, number) else {
            return Ok(None);
        };
        let (Some(fix), Source::Workflow { run: id } | Source::Person { run: Some(id), .. }) =
            (taken.fix, taken.source)
        else {
            return Ok(None);
        };
        if let Some(awaited) = fix.run
            && let Some(run) = self.gh.run_if_any(repo, awaited).await?
            && (run.unfinished() || run.passed() || run.failed())
        {
            return Ok(Some(run));
        }
        let failed = self.gh.run(repo, id).await?;
        let runs = self
            .gh
            .all_runs_like(repo, &failed)
            .await
            .with_context(|| {
                format!(
                    "reading the runs of {repo}'s {} workflow on {}",
                    failed.workflow, failed.branch
                )
            })?;
        let mut compared: BTreeMap<String, bool> = BTreeMap::new();
        for run in runs
            .iter()
            .filter(|run| run.id > failed.id)
            .filter(|run| run.unfinished() || run.passed() || run.failed())
            .filter(|run| !run.head_sha.eq_ignore_ascii_case(&failed.head_sha))
        {
            let sha = run.head_sha.to_ascii_lowercase();
            let has_it = match compared.get(&sha) {
                Some(has_it) => *has_it,
                None if compared.len() >= MAX_COMPARES => break,
                None => {
                    let has_it = self.has_fix(repo, &fix, &sha).await?;
                    compared.insert(sha, has_it);
                    has_it
                }
            };
            if has_it {
                return Ok(Some(run.clone()));
            }
        }
        Ok(None)
    }

    /// Whether commit `sha` of `repo` has all of `fix`: each commit of it is `sha`, or comes
    /// before it.
    async fn has_fix(&self, repo: &str, fix: &MergedFix, sha: &str) -> Result<bool> {
        for commit in &fix.commits {
            if commit.eq_ignore_ascii_case(sha) {
                continue;
            }
            let after = self.gh.comes_after(repo, commit, sha).await;
            if !after.with_context(|| {
                format!(
                    "comparing commits {} and {} of {repo}",
                    short(commit),
                    short(sha)
                )
            })? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Says once, on issue `number` of `repo` and in the feed, that it gets no plan while `run`,
    /// on a commit that has the fix kept with it, hasn't ended. That it waits for that run is
    /// kept first: when GitHub refuses the comment, later looks wait for the same one, and try
    /// again to say so. A run that takes the place of one that was cancelled is kept, not said
    /// again.
    pub(super) async fn tell_awaited(&mut self, repo: &str, number: u64, run: &Run) -> Result<()> {
        let Some(fix) = self.taken(repo, number).and_then(|taken| taken.fix) else {
            return Ok(());
        };
        let (plan, first) = (fix.plan, fix.run.is_none());
        let untold = first || fix.untold;
        if fix.run != Some(run.id) {
            self.change(repo, number, |t| {
                if let Some(fix) = &mut t.fix {
                    fix.run = Some(run.id);
                    fix.untold = untold;
                }
            })?;
        }
        if first {
            self.boss.tell(
                "info",
                &format!(
                    "Fix main first: {repo}#{number} gets no plan until run {} of the {} \
                     workflow ends: plan {plan} merged its fix, and that run tries it",
                    run.id, run.workflow
                ),
            );
        }
        if !untold {
            return Ok(());
        }
        self.gh
            .comment(
                repo,
                number,
                &format!(
                    "Plan {plan} ended with its fix merged, and [run {}]({}) of the {} workflow \
                     on commit {}, which has that fix, hasn't ended yet: the boss starts no plan \
                     for this issue until it does. If it passes, main has recovered and this \
                     issue closes; if it fails, this issue gets a plan of its own.",
                    run.id,
                    run.url,
                    run.workflow,
                    short(&run.head_sha)
                ),
            )
            .await?;
        self.change(repo, number, |t| {
            if let Some(fix) = &mut t.fix {
                fix.untold = false;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{Plan, StepState};

    fn on() -> IssueRef {
        IssueRef {
            number: 7,
            url: "https://github.com/acme/app/issues/7".into(),
        }
    }

    /// Issue #3851: a run is saved a while after its plan left the running ones. Until then what
    /// it merged isn't known, rather than nothing; once saved, its merged pull request is, and
    /// a run that is neither saved nor going merged nothing. A run that merged nothing and is
    /// being resumed may still merge.
    #[test]
    fn what_an_ended_plan_merged_is_unknown_until_its_run_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let (runs, going) = (dir.path().join("runs"), dir.path().join("going"));
        std::fs::create_dir_all(&going).unwrap();
        let progress = going.join("41.json");
        let read = || merged_by(&runs, &going, "run-41", &on());
        assert_eq!(read(), Some(Vec::new()));
        std::fs::write(&progress, r#"{"run_id":"run-41"}"#).unwrap();
        assert_eq!(read(), None);

        let save = |id: &str, state: StepState| {
            let text = "fix @alice:app Fix it\nship after fix pr @alice:app";
            let states = [("ship".to_owned(), state)].into_iter().collect();
            let plan = Plan::parse(text).unwrap();
            let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
            record.id = id.into();
            record.save(&runs).unwrap();
        };
        let stopped = StepState::Cancelled {
            peer: None,
            by: "alice".into(),
            why: None,
        };
        save("run-41", stopped);
        std::fs::write(
            &progress,
            r#"{"run_id":"run-42","resumes":{"run":"run-41"}}"#,
        )
        .unwrap();
        assert_eq!(read(), None, "run 42 resumes it");
        std::fs::remove_file(&progress).unwrap();
        assert_eq!(read(), Some(Vec::new()));

        let url = "https://github.com/acme/app/pull/43";
        save(
            "run-41",
            StepState::Done {
                peer: "alice".into(),
                output: format!("Pull request #43 was merged: {url}"),
                evidence: None,
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            },
        );
        assert_eq!(read(), Some(vec![(43, url.to_owned())]));
    }

    /// Issue #3851: run 41, for issue #7, ended at 100. What a run on the issue merged before
    /// that is no fix of what run 41 worked on; what the run that resumed it merged is, and so
    /// is what a later plan on the issue merged, but only when run 41 merged nothing itself.
    /// While a run that resumes it goes on, what it merged already isn't all yet.
    #[test]
    fn only_a_resume_or_a_later_replacement_adds_to_what_the_ended_plan_merged() {
        let pull = |n: u64| (n, format!("https://github.com/acme/app/pull/{n}"));
        let dir = tempfile::tempdir().unwrap();
        let (runs, going) = (dir.path().join("runs"), dir.path().join("going"));
        std::fs::create_dir_all(&going).unwrap();
        let read = || merged_by(&runs, &going, "run-41", &on());
        let save = |id: &str, finished: u64, merged: Option<u64>, resumes: Option<&str>| {
            let text = "fix @alice:app Fix it\nship after fix pr @alice:app";
            let done = |output: String| StepState::Done {
                peer: "alice".into(),
                output,
                evidence: None,
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            };
            let ship = match merged {
                Some(n) => done(format!("Pull request #{n} was merged: {}", pull(n).1)),
                None => StepState::Cancelled {
                    peer: None,
                    by: "alice".into(),
                    why: None,
                },
            };
            let states = [
                ("fix".to_owned(), done("Fixed.".into())),
                ("ship".to_owned(), ship),
            ];
            let plan = Plan::parse(text).unwrap();
            let states = states.into_iter().collect();
            let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
            record.id = id.into();
            record.finished_unix = finished;
            record.resumes = resumes.map(str::to_owned);
            record.tracked = Some(crate::tracker::TrackedRun {
                repo: Some("acme/app".into()),
                issue: Some(on()),
                ..Default::default()
            });
            record.save(&runs).unwrap();
        };
        save("run-30", 50, Some(40), None);
        save("run-41", 100, None, None);
        assert_eq!(read(), Some(Vec::new()), "run 30 merged before it");
        save("run-50", 150, Some(44), None);
        assert_eq!(read(), Some(vec![pull(44)]), "run 50 replaced it");

        save("run-41", 100, Some(43), None);
        assert_eq!(read(), Some(vec![pull(43)]));
        let progress = going.join("42.json");
        let resuming = r#"{"run_id":"run-42","resumes":{"run":"run-41"}}"#;
        std::fs::write(&progress, resuming).unwrap();
        assert_eq!(read(), None, "run 42 resumes it");
        save("run-42", 200, Some(45), Some("run-41"));
        std::fs::remove_file(&progress).unwrap();
        assert_eq!(read(), Some(vec![pull(43), pull(45)]));
    }

    /// Only a pull request of the issue's repository can be the fix its workflow tries.
    #[test]
    fn a_pull_request_of_another_repository_is_no_fix_of_this_one() {
        let url = "https://github.com/Acme/App/pull/43";
        assert!(pull_of(url, "acme/app", 43));
        assert!(!pull_of(url, "acme/app", 3));
        assert!(!pull_of(url, "acme/lib", 43));
    }
}
