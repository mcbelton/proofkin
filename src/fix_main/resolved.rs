//! Fix main first closes what is left of a real issue once it is resolved (#2813): a plan that
//! worked on it (`issue=` on its fixing step) passed with its pull requests merged, and main is
//! green again (see [`super::recovered`]). Plans on the issue that ended before without passing
//! left their step issues open, and those keep their run issues open: the boss closes them as not
//! planned, naming the plan that did the work (see [`crate::tracker::superseded_runs`] and
//! [`crate::tracker::close_superseded`]), then closes the issue, and their run issues close once
//! all their sub-issues are. An issue closed already (by the fix's pull request, or by the
//! workflow once main passed) has its leftover step issues closed the same way, once no plan on
//! it runs. That plan's record then keeps that it finished the issue (see
//! [`crate::tracker::keep_finished`]).

use anyhow::{Result, bail};

use super::{FixMainEvent, Intake, Source, Taken, short};
use crate::runs::RunRecord;
use crate::tracker::{self, DoneBy, IssueRef, Slot};

/// "plan 4 (run `r2`)", or "run `r2`" for a run without a plan ID.
fn named(plan: Option<u64>, run: &str) -> String {
    match plan {
        Some(plan) => format!("plan {plan} (run `{run}`)"),
        None => format!("run `{run}`"),
    }
}

/// "pull request [#9](…)", or "pull requests [#9](…) and [#10](…)".
fn pulls(pulls: &[(u64, String)]) -> String {
    let names: Vec<String> = pulls
        .iter()
        .map(|(number, url)| format!("[#{number}]({url})"))
        .collect();
    match names.as_slice() {
        [] => "its pull requests".to_owned(),
        [one] => format!("pull request {one}"),
        [first @ .., last] => format!("pull requests {} and {last}", first.join(", ")),
    }
}

impl Intake<'_> {
    /// Whether real issue `number` of `repo` (`taken`) is resolved now (see the module's docs):
    /// then the step issues that ended runs on it left open are closed as not planned, it is
    /// closed if it is open, and the feed and the audit log say so. Not while a plan works on
    /// it (its own, or any other whose issue it is), nor while main still fails. A closed issue
    /// no plan on it passed for has nothing left to close: it counts as resolved, though nothing
    /// is said. A plan the boss follows counts by its own record too, when nothing tracked its
    /// run on the issue (`track: off`, or a tracker that couldn't be reached). Fails, leaving
    /// the issue open, when a tracker can't be read or a step issue can't be closed: the next
    /// look tries again.
    pub(super) async fn resolve(&mut self, repo: &str, number: u64, taken: &Taken) -> Result<bool> {
        // A plan of it, or another on it, that still runs may still do its work.
        let working = self.live.iter().any(|plan| plan.works_on(repo, number));
        if working || taken.plan.as_ref().is_some_and(|plan| self.live(&plan.run)) {
            return Ok(false);
        }
        let on = vec![IssueRef {
            number,
            url: taken.url.clone(),
        }];
        let runs_dir = self.profile.runs_dir();
        let (dir, at) = (runs_dir.clone(), on.clone());
        let followed = taken.plan.clone().filter(|plan| plan.followed);
        let find = move || {
            DoneBy::find(&dir, &at)
                .or_else(|| DoneBy::of(&RunRecord::load(&dir, &followed?.run).ok()?))
        };
        let Some(mut by) = tokio::task::spawn_blocking(find).await? else {
            if !taken.open {
                self.change(repo, number, |t| t.resolved = true)?;
            }
            return Ok(false);
        };
        let green = if taken.open {
            let (Source::Workflow { run: id } | Source::Person { run: Some(id), .. }) =
                taken.source
            else {
                return Ok(false);
            };
            let failed = self.gh.run(repo, id).await?;
            let now = self.main_now(repo, &failed).await?;
            let Some(passed) = now.recovered() else {
                return Ok(false);
            };
            format!(
                "[run {}]({}) of the {} workflow passed on commit {}",
                passed.id,
                passed.url,
                passed.workflow,
                short(&passed.head_sha)
            )
        } else {
            String::new()
        };
        if !self.still_holds(repo, number).await? {
            return Ok(false);
        }
        // The issue is resolved: that plan finished it, whatever else it finished.
        let resolved = &on[0];
        if !by.done.iter().any(|done| done.url == resolved.url) {
            by.done.push(resolved.clone());
        }
        let (dir, doer) = (runs_dir, by.clone());
        let superseded =
            tokio::task::spawn_blocking(move || tracker::superseded_runs(&dir, &doer)).await?;
        let (mut closed, mut settle, mut problems) = (0, Vec::new(), Vec::new());
        for run in &superseded {
            let Some(tracked) = run.repo.as_deref() else {
                continue;
            };
            let tracker = tracker::open_repo(self.profile, tracked, Slot::Main).await?;
            let steps = tracker::close_superseded(&tracker, run, &by).await?;
            problems.extend(steps.problems);
            closed += steps.issues.len();
            if let Some(issue) = steps.run_issue {
                settle.push((tracker, issue, steps.run_issue_reopen));
            }
        }
        // A step issue left open keeps its run issue open: the next look tries again before
        // the issue counts as resolved.
        if !problems.is_empty() {
            bail!(
                "closing the step issues earlier runs on it left open: {}",
                problems.join("; ")
            );
        }
        let doer = format!(
            "{} passed and {} merged",
            named(by.plan, &by.run),
            pulls(&by.pulls)
        );
        let steps = match closed {
            0 => String::new(),
            1 => " and the step issue an earlier run on it left open, as not planned".to_owned(),
            n => format!(" and the {n} step issues earlier runs on it left open, as not planned"),
        };
        if taken.open {
            let body = format!(
                "**Resolved**: {doer}, and main is green again: {green}. The boss closes this \
                 issue{steps}."
            );
            self.gh.comment(repo, number, &body).await?;
            self.gh.close_issue(repo, number).await?;
        }
        self.change(repo, number, |t| {
            t.resolved = true;
            t.open = false;
        })?;
        // The plan's record keeps that it finished the issue, as the run lists and later plans
        // read it.
        let (dir, run, issue) = (self.profile.runs_dir(), by.run.clone(), on[0].clone());
        let kept =
            tokio::task::spawn_blocking(move || tracker::keep_finished(&dir, &run, &issue)).await?;
        if let Err(e) = kept {
            self.boss.tell(
                "warn",
                &format!(
                    "Fix main first: couldn't keep on {} that it resolved {repo}#{number}: {e:#}",
                    named(by.plan, &by.run)
                ),
            );
        }
        for (tracker, issue, reopen) in settle {
            if let Err(e) = tracker::settle_superseded(self.profile, &tracker, issue, reopen).await
            {
                self.boss.tell(
                    "warn",
                    &format!(
                        "Fix main first: couldn't close run issue {}#{issue} yet: {e:#}",
                        tracker.config.repo
                    ),
                );
            }
        }
        let what = if taken.open {
            format!("closed {repo}#{number}{steps}")
        } else if closed > 0 {
            format!("closed{}", steps.trim_start_matches(" and"))
        } else {
            "had nothing left to close".to_owned()
        };
        self.boss.tell(
            "info",
            &format!("Fix main first: {repo}#{number} is resolved, {doer}: the boss {what}."),
        );
        let plan = taken.plan.clone().map(|mut plan| {
            if let Some(id) = by.plan {
                plan.plan = id;
                plan.run.clone_from(&by.run);
            }
            plan
        });
        self.audit(FixMainEvent::Resolved, repo, number, plan.as_ref());
        Ok(true)
    }
}
