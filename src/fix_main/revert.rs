//! The revert Fix main first proposes (#1879). A real break's issue that is still open once the
//! profile's limit passed since the boss found it (`proofkin plans fix-main-first on
//! --revert-after MINUTES`, 2 hours by default) may need a revert. Only the result of the
//! plan's `find` step can name the pull request to revert (#3939). While the fix is in review
//! or shipping, or its pull request is open, the boss proposes nothing.
//!
//! A revert always asks the owner first, Fix main first on or not: the boss comments on the
//! issue that it proposes it, says so in the feed and the audit log, and asks the owner to
//! approve it. Approved, it drafts and starts an urgent plan that reverts that pull request, whose
//! pull request closes the issue (so it merges through the hold). Declined, it leaves main to the
//! plan that fixes it forward, and doesn't ask again for that issue.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{Intake, Members, NO_WAITS, PlanRef, Priority, Profile, RETRY_MS, Verdict, now_ms};
use crate::audit::FixMainEvent;
use crate::plan::{Plan, StepState};
use crate::pulls::retry::{self, PullRef};
use crate::resume::{automatic, queued};
use crate::runs::RunRecord;
use crate::tracker::TrackedRun;

/// How the line a real break's plan ends its first step's result with starts: `Broke main: #N`.
pub const BROKE_MAIN: &str = "Broke main: ";

/// The revert the boss proposed for a real break.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revert {
    /// The pull request that broke main, and find's verdict.
    pub pull: u64,
    #[serde(default)]
    pub why: String,
    /// When the boss proposed it (Unix milliseconds).
    pub asked_ms: u64,
    /// The owner's answer, once they gave it: approved, or declined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<bool>,
    /// The plan that reverts it, once it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanRef>,
}

/// What the boss knows about the fix while the plan runs.
#[derive(Clone)]
pub struct Progress {
    pub find: Finding,
    /// The fix is in review, shipping, open on GitHub or already merged.
    pub shipping: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    /// The verdict or the outcome of the fix isn't known yet.
    Pending,
    NoPull,
    NoMerge(String),
    Broke(u64, String),
}

impl Finding {
    /// Only a verdict line counts, not a mention of a pull request in the diagnosis.
    pub fn read(output: &str) -> Self {
        let mut found = Self::NoPull;
        let mut ambiguous = false;
        let mut lines = output.lines().map(str::trim).filter(|s| !s.is_empty());
        let mut previous = None;
        while let Some(raw) = lines.next() {
            let line = raw.trim_matches(['`', '*']).trim();
            if line.starts_with("No merge broke main") {
                // Older prompts often got the reason on an adjacent line. Don't publish
                // the rest of the step's report on GitHub.
                if line.trim_end_matches(['.', ':']) == "No merge broke main"
                    && let Some(reason) = lines.next().or(previous)
                {
                    return Self::NoMerge(quote(&format!("No merge broke main: {reason}")));
                }
                return Self::NoMerge(quote(raw));
            }
            previous = Some(raw);
            let Some(rest) = line
                .strip_prefix(BROKE_MAIN)
                .and_then(|s| s.trim_start().strip_prefix('#'))
            else {
                continue;
            };
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            let Ok(pull) = rest[..end].parse::<u64>() else {
                continue;
            };
            let tail = &rest[end..];
            if pull == 0 || tail.starts_with(char::is_alphanumeric) {
                continue;
            }
            // A single line can name alternatives too, e.g. "#41 or #42".
            if let Some((between, other)) = tail.split_once('#') {
                ambiguous |=
                    only_separates(between) && other.starts_with(|c: char| c.is_ascii_digit());
            }
            ambiguous |= matches!(found, Self::Broke(other, _) if other != pull);
            found = Self::Broke(pull, quote(line));
        }
        if ambiguous { Self::NoPull } else { found }
    }
}

/// Whether `between`, the text between two pull requests, only lists them as alternatives, as in
/// "#41, or #42" and "#41 and/or #42".
fn only_separates(between: &str) -> bool {
    between
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '/' | '|' | '&'))
        .filter(|word| !word.is_empty())
        .all(|word| word.eq_ignore_ascii_case("or") || word.eq_ignore_ascii_case("and"))
}

/// Bound what goes from a step's result to the owner or a public issue.
fn quote(text: &str) -> String {
    crate::redact::redact(text).0.chars().take(600).collect()
}

/// Whether the boss is about to resume stopped run `run`: by itself, or as its owner queued.
fn resume_coming(profile: &Profile, run: &str) -> bool {
    (!profile.config.auto_resume_off && automatic::pending(profile, run))
        || matches!(queued::queued(profile, run), Ok(Some(_)))
}

/// Read the saved run after its checkpoint goes away. A failed PR step can leave a pull
/// request open: the boss keeps its link in a receipt even after a restart.
fn saved_run(profile: &Profile, run: &str) -> Result<(Finding, Vec<PullRef>)> {
    // Read before the checkpoints: a resume's is saved before what announced it goes.
    let resumes = resume_coming(profile, run);
    if crate::resume::still_going(&profile.runs_in_progress_dir(), run).is_some() {
        return Ok((Finding::Pending, Vec::new()));
    }
    let record = match RunRecord::load(&profile.runs_dir(), run) {
        Ok(record) => record,
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok((Finding::NoPull, Vec::new()));
        }
        Err(e) => return Err(e),
    };
    if resumes {
        return Ok((Finding::Pending, Vec::new()));
    }
    let find = record.steps.iter().find(|s| s.step.id == "find");
    let Some(StepState::Done { output, .. }) = find.map(|s| &s.state) else {
        return Ok((Finding::NoPull, Vec::new()));
    };
    let finding = Finding::read(output);
    if !matches!(finding, Finding::Broke(..)) {
        return Ok((finding, Vec::new()));
    }
    Ok(match unmerged_pulls(profile, &record)? {
        Some(pulls) => (finding, pulls),
        None => (Finding::Pending, Vec::new()),
    })
}

/// The pull requests saved run `record` left, which can still be open; none once one merged.
fn unmerged_pulls(profile: &Profile, record: &RunRecord) -> Result<Option<Vec<PullRef>>> {
    if !crate::tracker::pulls_merged_by(record).is_empty() {
        return Ok(None);
    }
    let mut pulls = Vec::new();
    let receipts = retry::for_run(profile, &record.id)?;
    for step in record.steps.iter().filter(|s| s.step.pr) {
        if let Some(pull) = step.state.finished_pull() {
            if pull.merged {
                return Ok(None);
            }
            pulls.push(pull.link());
        } else if let Some(receipt) = receipts.get(&step.step.id) {
            pulls.push(receipt.pull.clone());
        }
    }
    Ok(Some(pulls))
}

/// What the runs of other plans than `run`'s on issue `number` of `repo` left, of those that
/// ended since `since` (Unix seconds), as [`unmerged_pulls`] has it; none too while one still
/// goes on, as between a plan's end and its run being saved, or is about to be resumed.
fn replacement_pulls(
    profile: &Profile,
    members: &Members,
    run: &str,
    (repo, number): (&str, u64),
    since: u64,
) -> Result<Option<Vec<PullRef>>> {
    let own = crate::tracker::own_host(profile);
    let works_on = |text: &str, tracked: Option<&TrackedRun>| {
        let Ok(plan) = Plan::parse(text) else {
            return false;
        };
        // Where a tracked run's issues are is saved with it.
        let saved = tracked.and_then(|t| crate::tracker::saved_issues(&plan, Some(t)));
        let Some(saved) = saved else {
            let issues = super::live_issues(profile, &plan, &members.peers, &members.squads);
            return issues
                .iter()
                .any(|(on, n)| *n == number && on.eq_ignore_ascii_case(repo));
        };
        saved.iter().any(|(host, on, n)| {
            *n == number
                && on.eq_ignore_ascii_case(repo)
                && host.as_ref().is_none_or(|h| h.eq_ignore_ascii_case(&own))
        })
    };
    // A run is saved before its progress goes, so the saved runs are read last.
    if crate::ui::plans_going(&profile.runs_in_progress_dir())
        .iter()
        .any(|going| going.run_id != run && works_on(&going.text, going.tracked.as_ref()))
    {
        return Ok(None);
    }
    let mut pulls = Vec::new();
    let (_, saved) = crate::runs::index::RunIndex::open(&profile.runs_dir()).kept();
    for (id, kept) in saved {
        if id == run || kept.superseding.finished_unix() < since {
            continue;
        }
        let record = RunRecord::load(&profile.runs_dir(), &id)?;
        if !works_on(&record.plan_text, record.tracked.as_ref()) {
            continue;
        }
        if resume_coming(profile, &id) {
            return Ok(None);
        }
        let Some(left) = unmerged_pulls(profile, &record)? else {
            return Ok(None);
        };
        pulls.extend(left);
    }
    Ok(Some(pulls))
}

/// A resume keeps the plan's steps but writes a new record and its own PR receipts.
fn saved(profile: &Profile, run: &str) -> Result<(Finding, Vec<PullRef>)> {
    let (mut finding, mut pulls) = saved_run(profile, run)?;
    if finding == Finding::Pending {
        return Ok((finding, pulls));
    }
    let runs = crate::runs::index::RunIndex::open(&profile.runs_dir()).runs();
    let mut current = run;
    let mut seen = std::collections::BTreeSet::new();
    while let Some(next) = runs.iter().find(|r| r.resumes.as_deref() == Some(current)) {
        anyhow::ensure!(seen.insert(&next.id), "cyclic resume of run {run}");
        current = &next.id;
        let (resumed, more) = saved_run(profile, current)?;
        if resumed == Finding::Pending {
            return Ok((resumed, more));
        }
        finding = resumed;
        pulls.extend(more);
    }
    Ok((finding, pulls))
}

impl Intake<'_> {
    /// Whether one of `pulls`, which stopped runs left, is open in `repo` or merged there.
    async fn any_fix(&self, repo: &str, pulls: &[PullRef]) -> Result<bool> {
        for pull in pulls {
            if self.gh.open_or_merged(repo, pull).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn finding(&self, repo: &str, number: u64, plan: &PlanRef) -> Result<Finding> {
        let finding = if let Some(progress) = self.boss.fix_progress(&plan.run) {
            if progress.shipping && matches!(progress.find, Finding::Broke(..)) {
                return Ok(Finding::Pending);
            }
            progress.find
        } else if self.live(&plan.run) {
            return Ok(Finding::Pending);
        } else {
            let (profile, run) = (self.profile.clone(), plan.run.clone());
            let (finding, pulls) =
                tokio::task::spawn_blocking(move || saved(&profile, &run)).await??;
            if matches!(finding, Finding::Broke(..)) && self.any_fix(repo, &pulls).await? {
                return Ok(Finding::Pending);
            }
            finding
        };
        if !matches!(finding, Finding::Broke(..)) {
            return Ok(finding);
        }
        // A replacement plan can be working on the same issue after this one stopped.
        if self
            .boss
            .plans()
            .iter()
            .any(|other| other.run != plan.run && other.works_on(repo, number))
        {
            return Ok(Finding::Pending);
        }
        // Or it stopped too, and left its pull request open.
        let since = self
            .taken(repo, number)
            .map_or(0, |taken| taken.taken_ms / 1000);
        let members = self.boss.members().unwrap_or_default();
        let (profile, run, on) = (self.profile.clone(), plan.run.clone(), repo.to_owned());
        let left = tokio::task::spawn_blocking(move || {
            replacement_pulls(&profile, &members, &run, (&on, number), since)
        })
        .await??;
        let Some(pulls) = left else {
            return Ok(Finding::Pending);
        };
        if self.any_fix(repo, &pulls).await? {
            return Ok(Finding::Pending);
        }
        // A joined report can get its own plan before GitHub even lists the first run
        // with the merged fix. Only a failure of that workflow with the fix rules it out.
        if self.taken(repo, number).is_some_and(|t| t.fix.is_some()) {
            let tried = self.run_on_fix(repo, number).await?;
            if !tried.is_some_and(|run| run.failed()) {
                return Ok(Finding::Pending);
            }
        }
        if self.live(&plan.run)
            && self
                .boss
                .fix_progress(&plan.run)
                .is_none_or(|p| p.shipping || p.find != finding)
        {
            return Ok(Finding::Pending);
        }
        Ok(finding)
    }

    /// Proposes reverting what broke main for open real issue `number` of `repo` once no fix
    /// merged within the limit, and acts on the owner's answer (see the module's docs).
    pub(super) async fn revert(&mut self, repo: &str, number: u64) -> Result<()> {
        let Some(taken) = self.taken(repo, number) else {
            return Ok(());
        };
        let Some(plan) = taken.plan.clone() else {
            return Ok(());
        };
        if taken.verdict != Some(Verdict::Real)
            || taken
                .revert
                .as_ref()
                .is_some_and(|r| r.approved == Some(false) || r.plan.is_some())
        {
            return Ok(());
        }
        let limit = self.profile.config.fix_main_revert_after();
        let since = taken.real_ms.unwrap_or(taken.taken_ms);
        let limit_ms = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX);
        if now_ms().saturating_sub(since) < limit_ms {
            return Ok(());
        }
        let within = crate::pulls::duration_words(limit);
        let issue = format!("{repo}#{number}");
        // Recheck even a saved proposal: an earlier version could guess a pull request, or
        // the plan could have started shipping while the owner considered the proposal.
        let (pull, why) = match self.finding(repo, number, &plan).await? {
            Finding::Pending => {
                if self.live(&plan.run) && !taken.overdue_told {
                    self.change(repo, number, |t| t.overdue_told = true)?;
                    self.boss.tell(
                        "warn",
                        &format!(
                            "Fix main first: {issue} is still open after {within}. The boss \
                             waits for plan {} before considering a revert.",
                            plan.plan
                        ),
                    );
                }
                return Ok(());
            }
            Finding::NoMerge(reason) => {
                if !taken.no_merge_told {
                    let message = format!(
                        "A revert wouldn't help. Plan {}'s `find` step said: {}",
                        plan.plan,
                        crate::outbound::code_span(&reason, 0)
                    );
                    self.gh.comment(repo, number, &message).await?;
                    self.change(repo, number, |t| t.no_merge_told = true)?;
                    self.boss
                        .tell("info", &format!("Fix main first: {issue}: {message}"));
                }
                return Ok(());
            }
            Finding::NoPull => {
                let merged = taken.facts.as_ref().map_or(&[][..], |f| f.pulls.as_slice());
                return self.tell_stuck(repo, number, &plan, merged, &within).await;
            }
            Finding::Broke(pull, why) => (pull, why),
        };
        if taken
            .revert
            .as_ref()
            .is_none_or(|r| r.pull != pull || r.why != why)
        {
            self.change(repo, number, |t| {
                t.revert = Some(Revert {
                    pull,
                    why: why.clone(),
                    asked_ms: now_ms(),
                    approved: None,
                    plan: None,
                });
            })?;
            self.boss.tell(
                "warn",
                &format!(
                    "Fix main first: no fix of {issue} merged within {within}: the boss \
                     proposes reverting #{pull} of {repo}, and asks you first"
                ),
            );
            self.audit_pull(
                FixMainEvent::RevertProposed,
                repo,
                number,
                Some(&plan),
                Some(pull),
            );
            self.gh
                .comment(
                    repo,
                    number,
                    &format!(
                        "No fix merged within {within}. The boss proposes reverting #{pull} \
                         (its plan found it broke main), and asks its owner first: it reverts \
                         nothing without their approval. Meanwhile plan {} goes on fixing main \
                         forward.",
                        plan.plan
                    ),
                )
                .await?;
            if self.finding(repo, number, &plan).await? != Finding::Broke(pull, why.clone()) {
                return Ok(());
            }
        }
        let title = format!("Revert #{pull} of {repo}? Main is failing ({issue})");
        let text = format!(
            "Main of {repo} is failing ({issue}, {}), and no fix merged within {within}. \
             Plan {}'s find step said: \"{why}\"\n\nApprove to have the \
             boss revert #{pull}: it starts an urgent plan that reverts its merge on main, whose \
             pull request closes {issue}. Reject to leave main to plan {}.",
            taken.url, plan.plan, plan.plan
        );
        let key = format!("fix-main revert {issue} {} #{pull} {why}", plan.run);
        match self.boss.approval(&key, &title, &text) {
            None => Ok(()),
            Some(false) => {
                self.change(repo, number, |t| {
                    if let Some(revert) = &mut t.revert {
                        revert.approved = Some(false);
                    }
                })?;
                self.boss.tell(
                    "info",
                    &format!(
                        "Fix main first: you declined reverting #{pull} of {repo}: plan {} goes \
                         on fixing {issue} forward",
                        plan.plan
                    ),
                );
                self.audit_pull(
                    FixMainEvent::RevertDeclined,
                    repo,
                    number,
                    Some(&plan),
                    Some(pull),
                );
                self.gh
                    .comment(
                        repo,
                        number,
                        &format!(
                            "The owner declined reverting #{pull}: plan {} goes on fixing main \
                             forward.",
                            plan.plan
                        ),
                    )
                    .await
            }
            Some(true) => {
                if taken.revert.as_ref().and_then(|r| r.approved) != Some(true) {
                    self.change(repo, number, |t| {
                        if let Some(revert) = &mut t.revert {
                            revert.approved = Some(true);
                        }
                    })?;
                    self.audit_pull(
                        FixMainEvent::RevertApproved,
                        repo,
                        number,
                        Some(&plan),
                        Some(pull),
                    );
                }
                self.start_revert(repo, number, pull).await
            }
        }
    }

    /// A failed or inconclusive find leaves the decision to the owner, even if other steps
    /// are still running.
    async fn tell_stuck(
        &mut self,
        repo: &str,
        number: u64,
        plan: &PlanRef,
        merged: &[u64],
        within: &str,
    ) -> Result<()> {
        if self.taken(repo, number).is_none_or(|t| t.stuck_told) {
            return Ok(());
        }
        let candidates = if merged.is_empty() {
            "The boss knows of no pull request merged since main last passed.".to_owned()
        } else {
            let pulls: Vec<String> = merged.iter().map(|pull| format!("#{pull}")).collect();
            format!("Merged since main last passed: {}.", pulls.join(", "))
        };
        let decision = format!(
            "Plan {} found no pull request to revert, so the owner decides.",
            plan.plan
        );
        self.gh
            .comment(
                repo,
                number,
                &format!(
                    "This issue is still open after {within}. {decision} The `find` step of \
                     run {} gave no verdict, so the boss can't propose a revert. \
                     {candidates} The boss starts no other plan by itself, and this issue holds \
                     the merges of {repo} while it is open. Its owner can start a plan that names \
                     this issue (`issue={repo}#{number}`), to fix main or to revert the pull \
                     request that broke it; close this issue, if main is fine; or release a \
                     single pull request with **Merge anyway**.",
                    plan.run
                ),
            )
            .await?;
        self.change(repo, number, |t| t.stuck_told = true)?;
        self.audit(FixMainEvent::NoPullToRevert, repo, number, Some(plan));
        self.boss.tell(
            "warn",
            &format!(
                "Fix main first: {repo}#{number} needs you: it is still open after {within}. \
                 {decision} {candidates} The issue says what you can do"
            ),
        );
        Ok(())
    }

    /// Drafts and starts the urgent plan that reverts pull request `pull`, which broke main as
    /// open issue `number` of `repo` says, as its owner approved, while this agent still holds
    /// the issue (see [`Intake::still_holds`]) and it still asks for a plan (see
    /// [`Intake::gone`]), each read again right before the start: a draft, a read of what it waits
    /// for (see [`Intake::unheld`]) or a start that fails is said once, and tried again
    /// [`RETRY_MS`] later, but a failed read of the issue or of who holds it fails the look, and
    /// the next one tries again.
    async fn start_revert(&mut self, repo: &str, number: u64, pull: u64) -> Result<()> {
        let Some(taken) = self.taken(repo, number) else {
            return Ok(());
        };
        if self.stays_dropped(repo, number).await? {
            return Ok(());
        }
        if taken
            .problem
            .as_ref()
            .is_some_and(|p| now_ms().saturating_sub(p.at_ms) < RETRY_MS)
        {
            return Ok(());
        }
        let issue = self.draft_issue(repo, number);
        let goal = format!(
            "Revert pull request #{pull} of {repo}: it broke main, as issue {issue} says, and no \
             fix merged in time. Its owner approved the revert. In one step, revert the merge of \
             #{pull} on main (`git revert -m 1` of its merge commit, or `git revert` of its \
             squashed commit), run the failing tests the issue names, and open a pull request. \
             Put issue={issue} on that step, so its pull request's Closes names {issue}. Change \
             nothing else. {NO_WAITS}"
        );
        let ask = crate::plan_draft::Ask {
            goal: Some(goal),
            issue: Some(crate::plan_draft::Subject::Issue(issue.clone())),
            ..crate::plan_draft::Ask::default()
        };
        let (text, left_out) = match self.boss.draft(ask).await {
            Ok(text) => {
                let (text, left_out) = match self.unheld(repo, &text).await {
                    Ok(unheld) => unheld,
                    Err(e) => {
                        return self.failed(repo, number, "read what its plan waits for", &e);
                    }
                };
                let text = self.placed(repo, number, text, &left_out);
                let text = crate::plan::with_priority(&text, Priority::Urgent);
                (text, left_out)
            }
            Err(e) => return self.failed(repo, number, "draft the revert's plan", &e),
        };
        if !self.still_holds(repo, number).await? {
            return Ok(());
        }
        if let Some(why) = self.gone(repo, number).await? {
            return self.drop_plan(repo, number, "the revert's plan", why).await;
        }
        // The fix may have started shipping while the revert was being drafted.
        let (Some(plan), Some(approved)) = (&taken.plan, &taken.revert) else {
            return Ok(());
        };
        if self.finding(repo, number, plan).await? != Finding::Broke(pull, approved.why.clone()) {
            return Ok(());
        }
        let (plan, run) = match self.boss.start(text).await {
            Ok(started) => started,
            Err(e) => return self.failed(repo, number, "start the revert's plan", &e),
        };
        let started = PlanRef {
            plan,
            run,
            priority: Priority::Urgent,
            followed: false,
            untold: false,
        };
        self.change(repo, number, |t| {
            if let Some(revert) = &mut t.revert {
                revert.plan = Some(started.clone());
            }
            t.problem = None;
        })?;
        self.boss.tell(
            "info",
            &format!(
                "Fix main first: started plan {plan} at priority urgent to revert #{pull} of \
                 {repo}, as you approved ({issue})"
            ),
        );
        self.audit_pull(
            FixMainEvent::Reverting,
            repo,
            number,
            Some(&started),
            Some(pull),
        );
        self.gh
            .comment(
                repo,
                number,
                &format!(
                    "The owner approved reverting #{pull}: the boss started plan {plan} (run {}) \
                     to revert it. Its pull request closes this issue.{left_out}",
                    started.run
                ),
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unambiguous_verdict_line_identifies_a_pull_request_to_revert() {
        assert_eq!(
            Finding::read("Found it.\n`Broke main: #42`\n"),
            Finding::Broke(42, "Broke main: #42".into())
        );
        for output in [
            "Not `Broke main: #42`",
            "Broke main: #0",
            "Broke main: #42x",
            "Broke main: #41 or #42",
            "Broke main: #41, or #42",
            "Broke main: #41 and/or #42",
            "Broke main: #41\nBroke main: #42",
        ] {
            assert_eq!(Finding::read(output), Finding::NoPull, "{output}");
        }
        let explained = "Broke main: #42 (#41 passes without it)";
        assert_eq!(
            Finding::read(explained),
            Finding::Broke(42, explained.into())
        );
        assert!(matches!(
            Finding::read("Broke main: #42\nNo merge broke main.\nThe date changed."),
            Finding::NoMerge(reason) if reason.contains("The date changed.")
        ));
    }
}
