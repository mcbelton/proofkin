//! The boss's side of automatic merges. A worker only reports readiness and waits for GitHub.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use tokio::sync::watch;
use tokio::task::JoinSet;

use super::{Plan, RunCancellation, RunContext, SentStep, SentWork, Step, StepState};
use crate::agent::{Agent, Delivered};
use crate::audit::{AuditEntry, AuditLog};
use crate::evidence::{Evidence, EvidenceKind, sha256_hex};
use crate::github::{GithubCredentials, UnattendedPull};
use crate::llm::{Access, LlmTask};
use crate::profile::{GithubAuth, PlanMerge, Profile};
use crate::protocol::{Phase, Progress, ReadyPullRequest, Waiting};
use crate::pulls::retry::{PullWork, Watching};
use crate::resume::ContinuedPull;
use crate::tracker::GhApi;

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

pub(super) fn all_approved(plan: &Plan, states: &BTreeMap<String, StepState>) -> bool {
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
    if let Some(takeover) = &ask.takeover
        && takeover.pull.number != ready.number
    {
        bail!("the folder's agent reported a different pull request from the one it took over");
    }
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
    if let Some(takeover) = &ask.takeover
        && !takeover.pull.in_repo(&host, &slug)
    {
        bail!("the folder's agent no longer shares the repository of the adopted pull request");
    }
    let id = tokio::select! {
        biased;
        _ = cancelled.cancelled() => bail!("the plan was cancelled"),
        _ = stopped.cancelled() => bail!("the step ended before the boss could merge"),
        checked = creds.check_plan_merge(&host, &slug, &ask.branch, ready) => checked?,
    };
    merge_for_owner(
        agent,
        &profile,
        &creds,
        run,
        step,
        sent.task_id,
        task,
        &slug,
        &id,
        ready,
        &cancelled,
        Some(&stopped),
        started,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn merge_for_owner(
    agent: &Agent,
    profile: &Profile,
    creds: &GithubCredentials,
    run: Option<&str>,
    step: &str,
    task_id: u64,
    task: &LlmTask,
    slug: &str,
    id: &str,
    ready: &ReadyPullRequest,
    cancelled: &RunCancellation,
    stopped: Option<&RunCancellation>,
    started: SystemTime,
) -> Result<()> {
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
    if cancelled.requested() || stopped.is_some_and(RunCancellation::requested) || agent.standby() {
        bail!("the step stopped before the boss could merge");
    }
    creds.merge_plan_pull(slug, id, ready).await?;
    let location = run.map_or_else(
        || format!("step {step}"),
        |run| format!("step {step} of run {run}"),
    );
    let text = format!(
        "{}{} for its owner ({location}, head {}, GitHub account {}).",
        crate::audit::MERGE_RECORD,
        ready.url,
        ready.head,
        creds.user
    );
    let mut entry = AuditEntry::from_result(
        agent.name(),
        &agent.id(),
        task_id,
        task,
        Some(Access::Full),
        Ok(()),
        started,
    );
    entry.origin = Some(text.clone());
    entry.automatic_merge = true;
    AuditLog::new(profile.audit_path()).record(&entry);
    let comment = creds
        .comment_on_pull_request(
            id,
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

pub(super) fn watch_progress(pull: &ContinuedPull, text: &str, waiting: Waiting) -> Progress {
    let pr = &pull.request.pull;
    Progress {
        pull: Some(pr.clone()),
        waiting: Some(waiting),
        ..Progress::new(
            Phase::PullRequest,
            format!("pull request #{}: {text} ({})", pr.number, pr.url),
        )
    }
}

/// No clone or worker credentials: only verify readiness and, if allowed, merge it.
#[allow(clippy::too_many_arguments)]
pub(super) async fn watch_without_peer(
    agent: &Agent,
    ctx: &RunContext,
    step: &Step,
    pull: &ContinuedPull,
    mut sent: SentStep,
    approved: watch::Receiver<bool>,
    record_checks: bool,
    mut report: impl FnMut(Progress),
) -> Result<Delivered> {
    let repo = pull.repository()?;
    let (host, slug) = (repo.host.as_str(), repo.slug.as_str());
    let profile = ctx
        .owner_profile
        .as_ref()
        .context("the boss has no profile to watch the pull request")?;
    let pr = &pull.request.pull;
    let git = pull.git();
    let commit = git
        .commit
        .as_deref()
        .context("there is no signed commit for the pull request")?;
    let from = &pull.request.from;
    let mut task = LlmTask::new(
        step.provider,
        format!("Watch pull request #{} for merging", pr.number),
    );
    task.share.clone_from(&step.share);
    keep(ctx, &step.id, &sent);
    let _receipt = ctx.run_id.as_deref().and_then(|run| {
        let receipt = Watching::keep_for_merge(
            &profile.pull_retries_dir(),
            run,
            &step.id,
            sent.task_id,
            pr,
            PullWork {
                peer: from.clone(),
                branch: git.branch.clone(),
                commit: commit.to_owned(),
                repo: Some(repo.clone()),
            },
        );
        match receipt {
            Ok(receipt) => Some(receipt),
            Err(error) => {
                eprintln!(
                    "could not keep the watched pull request for run {run}, step {}: {error:#}",
                    step.id
                );
                None
            }
        }
    });
    let mut last = String::new();
    let mut waiting = |text: String, kind: Waiting| {
        if last != text {
            report(watch_progress(pull, &text, kind));
            last = text;
        }
    };
    let (merged, by_boss, creds) = loop {
        let started = SystemTime::now();
        let checked = async {
            let current = profile.reload()?;
            let creds = current.github()?;
            let state = creds
                .check_unattended_pull(host, slug, pr, &git.branch, commit)
                .await?;
            Ok::<_, anyhow::Error>((creds, state, current.config.plan_merge))
        }
        .await;
        match checked {
            Ok((creds, UnattendedPull::Merged, _)) => break (true, false, creds),
            Ok((creds, UnattendedPull::Closed, _)) => break (false, false, creds),
            Ok((_, UnattendedPull::Waiting(why), _)) => waiting(why.into(), Waiting::Github),
            Ok((creds, UnattendedPull::Ready { id, ready }, mode)) => {
                let approved = *approved.borrow();
                if step.merge_owner || mode == PlanMerge::Owner {
                    waiting("ready for you to merge".into(), Waiting::Merge);
                } else if !approved {
                    waiting(
                        "ready to merge; the boss is waiting for the plan's sign-offs".into(),
                        Waiting::Signoff,
                    );
                } else if let Some(note) = sent.merge_attempts.get(&ready.head) {
                    waiting(note.clone(), Waiting::Merge);
                } else {
                    sent.merge_attempts.insert(ready.head.clone(),
                        "the boss's previous merge attempt was interrupted; the merge is left to you".into());
                    keep(ctx, &step.id, &sent);
                    match merge_for_owner(
                        agent,
                        profile,
                        &creds,
                        ctx.run_id.as_deref(),
                        &step.id,
                        sent.task_id,
                        &task,
                        slug,
                        &id,
                        &ready,
                        &ctx.cancellation,
                        None,
                        started,
                    )
                    .await
                    {
                        Ok(()) => break (true, true, creds),
                        Err(error) => {
                            let note = format!(
                                "the boss left the merge to you: {}",
                                waiting_reason(&error)
                            );
                            sent.merge_attempts.insert(ready.head, note.clone());
                            keep(ctx, &step.id, &sent);
                            waiting(note, Waiting::Merge);
                        }
                    }
                }
            }
            Err(error) => waiting(
                format!(
                    "{}; waiting for {from}, another peer with the repository, or a person",
                    waiting_reason(&error)
                ),
                Waiting::Person,
            ),
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    };
    let mut output = if by_boss {
        format!(
            "Pull request #{} merged by the boss: {from} was gone ({})",
            pr.number, pr.url
        )
    } else {
        let ending = if merged {
            "merged"
        } else {
            "closed without being merged"
        };
        format!("Pull request #{} was {ending}: {}", pr.number, pr.url)
    };
    let mut evidence = Evidence::new(
        EvidenceKind::Task,
        agent.name(),
        agent.id(),
        agent.id(),
        sent.task_id,
    );
    evidence.prompt_sha256 = sha256_hex(task.prompt.as_bytes());
    if merged && record_checks {
        match crate::pulls::ci::merged_evidence(&GhApi::new(creds), slug, pr.number, &git.branch)
            .await
        {
            Ok(checks) => evidence.pull_request = checks,
            Err(error) => {
                output += &format!(
                    ". Couldn't verify the merged head's checks: {}",
                    waiting_reason(&error)
                )
            }
        }
    }
    Ok(Delivered {
        ok: merged,
        evidence: Some(agent.sign_evidence(evidence, &output)),
        output,
        verified: true,
        ..Delivered::default()
    })
}

fn waiting_reason(error: &anyhow::Error) -> String {
    let why = crate::redact::redact(&format!("{error:#}")).0;
    super::cut_text(&crate::runs::one_line(&why), 500)
}
