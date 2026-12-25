//! The revert Fix main first proposes (#1879). A real break's issue that is still open once the
//! profile's limit passed since the boss found it (`proofkin plans fix-main-first on
//! --revert-after MINUTES`, 2 hours by default) means no fix merged: main still fails. The boss
//! then proposes reverting the pull request the plan found broke main, which its first step
//! names at the end of its result (`Broke main: #N`, [`BROKE_MAIN`]); else the one pull request
//! merged between main's last pass and the failure, when there was only one ([`culprit`]).
//!
//! A revert always asks the owner first, Fix main first on or not: the boss comments on the
//! issue that it proposes it, says so in the feed and the audit log, and asks the owner to
//! approve it. Approved, it drafts and starts an urgent plan that reverts that pull request, whose
//! pull request closes the issue (so it merges through the hold). Declined, it leaves main to the
//! plan that fixes it forward, and doesn't ask again for that issue.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{Intake, NamedIssue, PlanRef, Priority, RETRY_MS, Verdict, now_ms};
use crate::audit::FixMainEvent;

/// How the line a real break's plan ends its first step's result with starts: `Broke main: #N`.
pub const BROKE_MAIN: &str = "Broke main: ";

/// The revert the boss proposed for a real break.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revert {
    /// The pull request that broke main, and how the boss knows (see [`culprit`]).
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

/// The pull request that broke main, and how the boss knows: the last `Broke main: #N` line of
/// the plan's `results`, if N is among the pull requests `merged` between the last pass and the
/// failure (or the triage couldn't read them); else the only one of `merged`.
pub fn culprit(results: &[String], merged: &[u64]) -> Option<(u64, String)> {
    let said = results
        .iter()
        .flat_map(|result| result.lines())
        .filter_map(|line| {
            let (_, rest) = line.split_once(BROKE_MAIN)?;
            let digits: String = rest
                .trim_start()
                .trim_start_matches('#')
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse::<u64>().ok().filter(|n| *n > 0)
        })
        .next_back();
    match (said, merged) {
        (Some(pull), _) if merged.is_empty() || merged.contains(&pull) => {
            Some((pull, "its plan found it broke main".to_owned()))
        }
        (_, [only]) => Some((
            *only,
            "it is the only pull request merged since main last passed".to_owned(),
        )),
        _ => None,
    }
}

impl Intake<'_> {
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
        let (pull, why) = match &taken.revert {
            Some(revert) => (revert.pull, revert.why.clone()),
            None => {
                let merged = taken
                    .facts
                    .as_ref()
                    .map(|f| f.pulls.clone())
                    .unwrap_or_default();
                let Some((pull, how)) = culprit(&self.boss.results(plan.plan), &merged) else {
                    let working = self.live(&plan.run)
                        || self.live.iter().any(|live| live.works_on(repo, number));
                    if !working {
                        return self.tell_stuck(repo, number, &plan, &merged, &within).await;
                    }
                    if !taken.overdue_told {
                        self.change(repo, number, |t| t.overdue_told = true)?;
                        self.boss.tell(
                            "warn",
                            &format!(
                                "Fix main first: no fix of {issue} merged within {within}, and \
                                 plan {} hasn't found which pull request broke main yet: the \
                                 boss proposes a revert once it has",
                                plan.plan
                            ),
                        );
                    }
                    return Ok(());
                };
                self.change(repo, number, |t| {
                    t.revert = Some(Revert {
                        pull,
                        why: how.clone(),
                        asked_ms: now_ms(),
                        approved: None,
                        plan: None,
                    });
                })?;
                self.boss.tell(
                    "warn",
                    &format!(
                        "Fix main first: no fix of {issue} merged within {within}: the boss \
                         proposes reverting #{pull} of {repo} ({how}), and asks you first"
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
                             ({how}), and asks its owner first: it reverts nothing without \
                             their approval. Meanwhile plan {} goes on fixing main forward.",
                            plan.plan
                        ),
                    )
                    .await?;
                (pull, how)
            }
        };
        let how = Some(why)
            .filter(|why| !why.is_empty())
            .map(|why| format!(" ({why})"))
            .unwrap_or_default();
        let title = format!("Revert #{pull} of {repo}? Main is failing ({issue})");
        let text = format!(
            "Main of {repo} is failing ({issue}, {}), and no fix merged within {within}: plan {} \
             still fixes it forward. Pull request #{pull} broke main{how}.\n\nApprove to have the \
             boss revert #{pull}: it starts an urgent plan that reverts its merge on main, whose \
             pull request closes {issue}. Reject to leave main to plan {}.",
            taken.url, plan.plan, plan.plan
        );
        let key = format!("fix-main revert {issue} #{pull}");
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

    /// Says once, on open real issue `number` of `repo` and in the feed, that its plan `plan`
    /// ended while the issue stays open, without saying which of `merged`, the pull requests
    /// merged since main last passed, broke main: the boss starts nothing more by itself, so its
    /// owner decides.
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
        self.gh
            .comment(
                repo,
                number,
                &format!(
                    "This issue is still open after {within}, and plan {} (run {}) ended without \
                     saying which pull request broke main, so the boss can't propose a revert. \
                     {candidates} The boss starts no other plan by itself, and this issue holds \
                     the merges of {repo} while it is open. Its owner can start a plan that names \
                     this issue (`issue={repo}#{number}`), to fix main or to revert the pull \
                     request that broke it; close this issue, if main is fine; or release a \
                     single pull request with **Merge anyway**.",
                    plan.plan, plan.run
                ),
            )
            .await?;
        self.change(repo, number, |t| t.stuck_told = true)?;
        self.boss.tell(
            "warn",
            &format!(
                "Fix main first: {repo}#{number} needs you: it is still open after {within}, and \
                 plan {} ended without saying which pull request broke main. {candidates} The \
                 issue says what you can do",
                plan.plan
            ),
        );
        Ok(())
    }

    /// Drafts and starts the urgent plan that reverts pull request `pull`, which broke main as
    /// open issue `number` of `repo` says, as its owner approved, while this agent still holds
    /// the issue (see [`Intake::still_holds`]) and it still asks for a plan (see
    /// [`Intake::gone`]), each read again right before the start: a draft or start that fails is
    /// said once, and tried again [`RETRY_MS`] later, but a failed read of the issue or of who
    /// holds it fails the look, and the next one tries again.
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
        let issue = format!("{repo}#{number}");
        let goal = format!(
            "Revert pull request #{pull} of {repo}: it broke main, as issue {issue} says, and no \
             fix merged in time. Its owner approved the revert. In one step, revert the merge of \
             #{pull} on main (`git revert -m 1` of its merge commit, or `git revert` of its \
             squashed commit), run the failing tests the issue names, and open a pull request. \
             Put issue={issue} on that step, so its pull request's Closes names {issue}. Change \
             nothing else."
        );
        let ask = crate::plan_draft::Ask {
            goal: Some(goal),
            issue: Some(crate::plan_draft::Subject::Issue(NamedIssue::Qualified {
                repo: repo.to_owned(),
                number,
            })),
            ..crate::plan_draft::Ask::default()
        };
        let text = match self.boss.draft(ask).await {
            Ok(text) => {
                let text = self.placed(repo, number, text);
                crate::plan::with_priority(&text, Priority::Urgent)
            }
            Err(e) => return self.failed(repo, number, "draft the revert's plan", &e),
        };
        if !self.still_holds(repo, number).await? {
            return Ok(());
        }
        if let Some(why) = self.gone(repo, number).await? {
            return self.drop_plan(repo, number, "the revert's plan", why).await;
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
                     to revert it. Its pull request closes this issue.",
                    started.run
                ),
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The plan's own `Broke main: #N` line names the pull request to revert when it is one of
    /// those merged since main last passed; else only a single merged pull request does.
    #[test]
    fn the_pull_request_to_revert_is_the_one_the_plan_found_among_those_merged() {
        let results = vec![
            "Tested the merges between 111 and bad.".to_owned(),
            "Found it.\n`Broke main: #42`\n".to_owned(),
        ];
        assert_eq!(culprit(&results, &[41, 42]).map(|(n, _)| n), Some(42));
        assert_eq!(culprit(&results, &[]).map(|(n, _)| n), Some(42));
        assert_eq!(culprit(&results, &[40, 41]), None, "not among those merged");
        assert_eq!(
            culprit(&[], &[41]),
            Some((
                41,
                "it is the only pull request merged since main last passed".to_owned()
            ))
        );
        assert_eq!(culprit(&["Broke main: #x".to_owned()], &[41, 42]), None);
    }
}
