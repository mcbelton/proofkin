//! The boss's side of automatic merges. A worker only reports readiness and waits for GitHub.

use std::collections::{BTreeMap, HashMap};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use tokio::task::JoinSet;

use super::{Plan, RunCancellation, RunContext, SentStep, SentWork, Step, StepState};
use crate::agent::Agent;
use crate::audit::{AuditEntry, AuditLog};
use crate::evidence::EvidenceKind;
use crate::llm::Access;
use crate::profile::{GithubAuth, PlanMerge, Profile};
use crate::protocol::{Phase, Progress, ReadyPullRequest};

#[derive(Default)]
pub(super) struct Merges {
    pulls: HashMap<String, Pull>,
    pub(super) jobs: JoinSet<Attempt>,
}

struct Pull {
    sent: SentStep,
    stopped: RunCancellation,
    checking: bool,
}

pub(super) struct Attempt {
    step: String,
    task: u64,
    head: String,
    note: String,
}

impl Merges {
    pub(super) fn watch(&mut self, ctx: &RunContext, step: &Step, sent: &SentStep) {
        if ctx.owner_profile.is_some() && step.pr && !step.merge_owner {
            self.pulls.insert(
                step.id.clone(),
                Pull {
                    sent: sent.clone(),
                    stopped: RunCancellation::default(),
                    checking: false,
                },
            );
        }
    }

    pub(super) fn stop(&mut self, step: &str) {
        if let Some(pull) = self.pulls.remove(step) {
            pull.stopped.request("the pull request step ended");
        }
    }

    pub(super) async fn finish(&mut self) {
        for (_, pull) in self.pulls.drain() {
            pull.stopped.request("the plan ended");
        }
        // Abort verification, but let a merge request already sent to GitHub report its result.
        while self.jobs.join_next().await.is_some() {}
    }

    pub(super) fn start_ready(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        plan: &Plan,
        states: &BTreeMap<String, StepState>,
    ) {
        let Some(profile) = &ctx.owner_profile else {
            return;
        };
        if self.pulls.is_empty() || ctx.cancellation.requested() || !all_approved(plan, states) {
            return;
        }
        for (step, pull) in &mut self.pulls {
            let Some(ready) = ready_in(&states[step]) else {
                continue;
            };
            if pull.checking || pull.sent.merge_attempts.contains_key(&ready.head) {
                continue;
            }
            let profile = profile.reload();
            if profile
                .as_ref()
                .is_ok_and(|p| p.config.plan_merge == PlanMerge::Owner)
            {
                return;
            }
            let agent = agent.clone();
            let (step, ready) = (step.clone(), ready.clone());
            let (stopped, cancelled) = (pull.stopped.clone(), ctx.cancellation.clone());
            let run = ctx.run_id.clone();
            // Reserve the head before contacting GitHub, including across a boss restart.
            pull.sent.merge_attempts.insert(
                ready.head.clone(),
                "the boss's previous merge attempt was interrupted; the merge is left to you"
                    .into(),
            );
            keep(ctx, &step, &pull.sent);
            pull.checking = true;
            let sent = pull.sent.clone();
            self.jobs.spawn(async move {
                let result = try_merge(
                    &agent,
                    profile,
                    run.as_deref(),
                    &step,
                    &sent,
                    &ready,
                    stopped,
                    cancelled,
                )
                .await;
                let note = result.err().map_or_else(String::new, |error| {
                    let why = crate::redact::redact(&format!("{error:#}")).0;
                    format!(
                        "the boss left the merge to you: {}",
                        super::cut_text(&crate::runs::one_line(&why), 500)
                    )
                });
                Attempt {
                    step,
                    task: sent.task_id,
                    head: ready.head,
                    note,
                }
            });
        }
    }

    pub(super) fn show_note(&self, step: &str, progress: &mut Progress) {
        if let Some(ready) = ready(progress)
            && let Some(pull) = self.pulls.get(step).filter(|p| !p.checking)
            && let Some(note) = pull
                .sent
                .merge_attempts
                .get(&ready.head)
                .filter(|n| !n.is_empty())
        {
            progress.text.push_str("; ");
            progress.text.push_str(note);
        }
    }

    pub(super) fn complete(
        &mut self,
        ctx: &RunContext,
        states: &mut BTreeMap<String, StepState>,
        attempt: Attempt,
    ) -> Option<String> {
        let Attempt {
            step,
            task,
            head,
            note,
        } = attempt;
        let pull = self
            .pulls
            .get_mut(&step)
            .filter(|p| p.sent.task_id == task)?;
        pull.checking = false;
        pull.sent.merge_attempts.insert(head.clone(), note.clone());
        keep(ctx, &step, &pull.sent);
        if note.is_empty() || !ready_in(&states[&step]).is_some_and(|ready| ready.head == head) {
            return None;
        }
        if let Some(StepState::Running {
            progress: Some(progress),
            ..
        }) = states.get_mut(&step)
        {
            self.show_note(&step, progress);
        }
        Some(step)
    }
}

fn keep(ctx: &RunContext, step: &str, sent: &SentStep) {
    if let Some(journal) = &ctx.journal {
        (journal.0)(step, sent);
    }
}

fn ready_in(state: &StepState) -> Option<&ReadyPullRequest> {
    match state {
        StepState::Running {
            progress: Some(progress),
            ..
        } => ready(progress),
        _ => None,
    }
}

fn ready(progress: &Progress) -> Option<&ReadyPullRequest> {
    progress
        .ready_pull_request
        .as_ref()
        .filter(|_| progress.phase == Phase::PullRequest)
}

fn all_approved(plan: &Plan, states: &BTreeMap<String, StepState>) -> bool {
    plan.steps.iter().filter(|step| step.approve).all(|step| {
        matches!(&states[&step.id], StepState::Done {
            evidence: Some(e), verified: true, ..
        } if e.kind == EvidenceKind::Approval && e.approved == Some(true))
    })
}

#[allow(clippy::too_many_arguments)]
async fn try_merge(
    agent: &Agent,
    profile: Result<Profile>,
    run: Option<&str>,
    step: &str,
    sent: &SentStep,
    ready: &ReadyPullRequest,
    stopped: RunCancellation,
    cancelled: RunCancellation,
) -> Result<()> {
    let profile = profile?;
    let started = SystemTime::now();
    let SentWork::Task { task, .. } = &sent.work else {
        bail!("the step didn't send a pull request task");
    };
    let ask = task
        .pull_request
        .as_deref()
        .context("the step didn't ask for a pull request")?;
    let creds = profile.github()?;
    let (host, slug) = agent
        .peers()
        .into_iter()
        .find(|peer| {
            sent.peer_id
                .as_ref()
                .is_some_and(|id| *id == peer.id.to_string())
        })
        .and_then(|peer| {
            peer.shares
                .into_iter()
                .find(|share| Some(&share.name) == task.share.as_ref())
        })
        .and_then(|share| {
            share
                .repo_parts()
                .map(|(host, slug)| (host.to_owned(), slug.to_owned()))
        })
        .context("the folder's agent didn't identify its linked GitHub repository")?;
    let id = tokio::select! {
        biased;
        _ = cancelled.cancelled() => bail!("the plan was cancelled"),
        _ = stopped.cancelled() => bail!("the step ended before the boss could merge"),
        checked = creds.check_plan_merge(&host, &slug, &ask.branch, ready) => checked?,
    };
    let current = profile.reload()?;
    if current.config.plan_merge != PlanMerge::Auto {
        bail!("automatic merges were turned off");
    }
    if current.account_profile()?.config.github
        != Some(GithubAuth::Gh {
            user: creds.user.clone(),
            host: creds.host.clone(),
        })
    {
        bail!("the boss's GitHub account changed while it was checking the pull request");
    }
    if cancelled.requested() || stopped.requested() {
        bail!("the step stopped before the boss could merge");
    }
    creds.merge_plan_pull(&slug, &id, ready).await?;
    let location = run.map_or_else(
        || format!("step {step}"),
        |run| format!("step {step} of run {run}"),
    );
    let text = format!(
        "The boss automatically merged {} for its owner ({location}, head {}, GitHub account {}).",
        ready.url, ready.head, creds.user
    );
    let mut entry = AuditEntry::from_result(
        agent.name(),
        &agent.id(),
        sent.task_id,
        task,
        Some(Access::Full),
        Ok(()),
        started,
    );
    entry.origin = Some(text.clone());
    AuditLog::new(profile.audit_path()).record(&entry);
    let comment = creds
        .comment_on_pull_request(
            &id,
            "The Proofkin boss merged this pull request for its owner.",
        )
        .await;
    agent.report_automatic_merge(match comment {
        Ok(()) => text,
        Err(error) => format!(
            "{text} It couldn't comment on GitHub: {}",
            crate::redact::redact(&format!("{error:#}")).0
        ),
    });
    Ok(())
}
