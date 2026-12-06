//! The boss's side of pull request steps: review declines and merge ready work.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail, ensure};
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
use crate::pulls::retry::{PullRef, PullWork, Watching};
use crate::pulls::reviews::{self, DeclineDecision};
use crate::pulls::{ChecksWait, CommitStatus, set_maintenance_status};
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
    review_note: Option<(PullRef, String)>,
}

pub(super) struct Attempt {
    step: String,
    task: u64,
    kind: AttemptKind,
    note: String,
}

enum AttemptKind {
    Merge(String),
    Review(PullRef),
}

struct ReviewBatch {
    pull: PullRef,
    declines: BTreeMap<String, String>,
    scope: String,
}

impl Merges {
    pub(super) fn watch(&mut self, ctx: &RunContext, step: &Step, sent: &SentStep) {
        if ctx.owner_profile.is_some() && step.pr {
            self.pulls.insert(
                step.id.clone(),
                Pull {
                    sent: sent.clone(),
                    stopped: RunCancellation::default(),
                    checking: false,
                    review_note: None,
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
        if self.pulls.is_empty() || ctx.cancellation.requested() {
            return;
        }
        let approved = all_approved(plan, states);
        for step in &plan.steps {
            // A paused pull request step isn't reviewed or merged until resumed (#1035).
            if ctx.pauses.holds(&step.id) {
                continue;
            }
            let Some(pull) = self.pulls.get_mut(&step.id).filter(|p| !p.checking) else {
                continue;
            };
            let StepState::Running {
                progress: Some(progress),
                ..
            } = &states[&step.id]
            else {
                continue;
            };
            if let Some(batch) = review_batch(plan, step, &pull.sent, progress)
                && let Ok(current) = profile.reload()
                && current.config.delegate_signoffs
            {
                // Reserve these declines before the model runs, including across restart.
                pull.sent
                    .reviewed_declines
                    .entry(pull_key(&batch.pull))
                    .or_default()
                    .extend(batch.declines.clone());
                keep(ctx, &step.id, &pull.sent);
                pull.checking = true;
                let (agent, run, step, sent) = (
                    agent.clone(),
                    ctx.run_id.clone(),
                    step.id.clone(),
                    pull.sent.clone(),
                );
                let (stopped, cancelled) = (pull.stopped.clone(), ctx.cancellation.clone());
                self.jobs.spawn(async move {
                    let note = try_review(
                        &agent,
                        &current,
                        run.as_deref(),
                        &step,
                        &sent,
                        &batch,
                        &stopped,
                        &cancelled,
                    )
                    .await
                    .unwrap_or_else(|error| {
                        format!(
                            "the boss left the declined comments to you: {}",
                            waiting_reason(&error)
                        )
                    });
                    Attempt {
                        step,
                        task: sent.task_id,
                        kind: AttemptKind::Review(batch.pull),
                        note,
                    }
                });
                continue;
            }
            let Some(ready) = ready(progress).filter(|_| !step.merge_owner && approved) else {
                continue;
            };
            if pull.sent.merge_attempts.contains_key(&ready.head) {
                continue;
            }
            let profile = profile.reload();
            if profile
                .as_ref()
                .is_ok_and(|p| p.config.plan_merge == PlanMerge::Owner)
            {
                continue;
            }
            let agent = agent.clone();
            let (step, ready) = (step.id.clone(), ready.clone());
            let (stopped, cancelled) = (pull.stopped.clone(), ctx.cancellation.clone());
            let (run, wait) = (ctx.run_id.clone(), ctx.merge_checks);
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
                    wait,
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
                    kind: AttemptKind::Merge(ready.head),
                    note,
                }
            });
        }
    }

    pub(super) fn show_note(&self, step: &str, progress: &mut Progress) {
        let Some(pull) = self.pulls.get(step) else {
            return;
        };
        let merge_note = ready(progress)
            .filter(|_| !pull.checking)
            .and_then(|ready| pull.sent.merge_attempts.get(&ready.head));
        let review_note = pull
            .review_note
            .as_ref()
            .and_then(|(pr, note)| (progress.pull.as_ref() == Some(pr)).then_some(note));
        for note in [review_note, merge_note].into_iter().flatten() {
            if !note.is_empty() && !progress.text.contains(note.as_str()) {
                progress.text.push_str("; ");
                progress.text.push_str(note);
            }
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
            kind,
            note,
        } = attempt;
        let pull = self
            .pulls
            .get_mut(&step)
            .filter(|p| p.sent.task_id == task)?;
        pull.checking = false;
        let applies = match kind {
            AttemptKind::Merge(head) => {
                let applies = !note.is_empty()
                    && ready_in(&states[&step]).is_some_and(|ready| ready.head == head);
                pull.sent.merge_attempts.insert(head, note);
                keep(ctx, &step, &pull.sent);
                applies
            }
            AttemptKind::Review(pr) => {
                let applies = !note.is_empty();
                if applies {
                    pull.review_note = Some((pr, note));
                }
                applies
            }
        };
        if !applies {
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

fn pull_key(pr: &PullRef) -> String {
    pr.url.trim_end_matches('/').to_ascii_lowercase()
}

fn review_batch(
    plan: &Plan,
    step: &Step,
    sent: &SentStep,
    progress: &Progress,
) -> Option<ReviewBatch> {
    if plan.delegate_off
        || step.delegate_off
        || step.comments_off
        || progress.phase != Phase::PullRequest
        || progress.waiting != Some(Waiting::Person)
        || progress.declined_reviews.is_empty()
    {
        return None;
    }
    let pr = progress.pull.as_ref()?;
    let seen = sent.reviewed_declines.get(&pull_key(pr));
    let declines: BTreeMap<_, _> = progress
        .declined_reviews
        .iter()
        .filter(|decline| !seen.is_some_and(|seen| seen.contains_key(&decline.thread_id)))
        .map(|decline| (decline.thread_id.clone(), decline.comment_id.clone()))
        .collect();
    if declines.is_empty() {
        return None;
    }
    let scope = super::pr_sources(plan, step)
        .iter()
        .map(|source| source.own_text())
        .chain(std::iter::once(step.own_text()))
        .collect::<Vec<_>>()
        .join("\n");
    Some(ReviewBatch {
        pull: pr.clone(),
        declines,
        scope,
    })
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

fn repository(agent: &Agent, sent: &SentStep, task: &LlmTask) -> Result<(String, String)> {
    agent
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
        .context("the folder's agent didn't identify its linked GitHub repository")
}

#[allow(clippy::too_many_arguments)]
async fn try_review(
    agent: &Agent,
    profile: &Profile,
    run: Option<&str>,
    step: &str,
    sent: &SentStep,
    batch: &ReviewBatch,
    stopped: &RunCancellation,
    cancelled: &RunCancellation,
) -> Result<String> {
    let SentWork::Task { task, .. } = &sent.work else {
        bail!("the step didn't send a pull request task");
    };
    let ask = task
        .pull_request
        .as_deref()
        .context("the step didn't ask for a pull request")?;
    let (host, slug) = repository(agent, sent, task)?;
    let pr = &batch.pull;
    ensure!(
        pr.in_repo(&host, &slug),
        "the pull request isn't in the folder's linked repository"
    );
    if let Some(takeover) = &ask.takeover {
        ensure!(
            takeover.pull.number == pr.number && takeover.pull.in_repo(&host, &slug),
            "the folder's agent reported a different pull request from the one it took over"
        );
    }
    let creds = profile.github()?;
    ensure!(
        creds.host.eq_ignore_ascii_case(&host),
        "the boss isn't signed in to GitHub on {host}"
    );
    let api = GhApi::new(creds.clone());
    let read = || creds.check_review_pull(&slug, pr.number, &ask.branch);
    let (initial, all_open, answers) = tokio::select! {
        biased;
        _ = cancelled.cancelled() => bail!("the plan was cancelled"),
        _ = stopped.cancelled() => bail!("the pull request step ended"),
        result = async {
            let initial = read().await?;
            let snapshot = reviews::read(&slug, &creds, &initial.id, false).await?;
            let threads: Vec<_> = snapshot.replied.iter().filter(|thread| {
                batch.declines.get(&thread.id).is_some_and(|id| thread.matches_decline(id))
            }).collect();
            ensure!(!threads.is_empty(), "the declined threads changed before the boss could review them");
            ensure!(creds.collaborator_can_write(&slug, &creds.user).await?,
                "the boss's GitHub account doesn't have write access to the repository");
            let diff = creds.pull_request_diff(&slug, pr.number).await?;
            ensure!(initial.same_revision(&read().await?),
                "the pull request changed while fetching its diff");
            let verdict = crate::signoff::review_declines(
                profile.clone(), agent.review_executor(), &initial.title, &diff, &batch.scope, &threads,
            ).await?;
            let run = run.map_or_else(String::new, |run| format!(" of run {run}"));
            verdict.record(
                profile, format!("Delegated review of declines on pull request #{} (step {step}{run}): {}", pr.number, pr.url),
                agent.name(), &agent.id(), sent.task_id,
            );
            let answers = verdict.answers?;
            let current = reviews::read(&slug, &creds, &initial.id, false).await?;
            ensure!(
                threads.iter().all(|thread| current.replied.contains(thread)),
                "the declined threads changed while the boss was reviewing them"
            );
            ensure!(initial.same_revision(&read().await?),
                "the pull request changed while the boss was reviewing the declines");
            Ok::<_, anyhow::Error>((initial, current.unresolved == answers.len(), answers))
        } => result?,
    };
    let fresh = profile.reload()?;
    ensure!(
        fresh.config.delegate_signoffs,
        "delegated sign-offs were turned off during the review"
    );
    ensure!(
        fresh.account_profile()?.config.github
            == Some(GithubAuth::Gh {
                user: creds.user.clone(),
                host: creds.host.clone(),
            }),
        "the boss's GitHub account changed during the review"
    );
    let upheld = answers
        .iter()
        .filter(|answer| answer.decision == DeclineDecision::Uphold)
        .count();
    let redone = answers.len() - upheld;
    // Resolve first; a redo can start another worker round and change the head.
    for decision in [DeclineDecision::Uphold, DeclineDecision::Redo] {
        for answer in answers.iter().filter(|answer| answer.decision == decision) {
            ensure!(
                !cancelled.requested() && !stopped.requested() && !agent.standby(),
                "the step stopped before the boss could reply"
            );
            reviews::reply_to_decline(&api, answer).await?;
        }
    }
    if all_open && redone == 0 {
        // A round with only declines failed the informational `proofkin` status on this
        // head. Clear just that status now that its threads are resolved, not any CI check.
        let current = read().await?;
        if initial.same_revision(&current) && current.decline_status {
            set_maintenance_status(
                &api,
                &slug,
                &current.head,
                CommitStatus::Success,
                "The boss reviewed and resolved the declined comments",
            )
            .await?;
        }
    }
    let upheld_text = if upheld == 1 { "comment" } else { "comments" };
    Ok(match (upheld, redone) {
        (0, n) => format!(
            "the boss asked for {n} declined {} to be redone",
            if n == 1 { "comment" } else { "comments" }
        ),
        (n, 0) => format!("the boss upheld {n} declined {upheld_text}"),
        (n, m) => {
            format!("the boss upheld {n} declined {upheld_text} and asked for {m} to be redone")
        }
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
    wait: ChecksWait,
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
    let (host, slug) = repository(agent, sent, task)?;
    if let Some(takeover) = &ask.takeover
        && !takeover.pull.in_repo(&host, &slug)
    {
        bail!("the folder's agent no longer shares the repository of the adopted pull request");
    }
    // Waits while the ready head's checks haven't started or finished.
    let id = tokio::select! {
        biased;
        _ = cancelled.cancelled() => bail!("the plan was cancelled"),
        _ = stopped.cancelled() => bail!("the step ended before the boss could merge"),
        checked = creds.check_plan_merge(&host, &slug, &ask.branch, ready, wait) => checked?,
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
    let mut pause_changes = ctx.pauses.subscribe();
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
                if ctx.pauses.holds(&step.id) {
                    waiting(
                        "ready to merge; paused by the plan's owner until it is resumed".into(),
                        Waiting::Person,
                    );
                } else if step.merge_owner || mode == PlanMerge::Owner {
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
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs(30)) => {}
            Ok(()) = pause_changes.changed() => {}
        }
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
    let deferred: Vec<String> = pull
        .request
        .signed
        .checks
        .iter()
        .filter(|check| check.fails_anyway())
        .map(|check| check.name.clone())
        .collect();
    // The work's checks this boss left to the pull request's CI: that CI is their gate.
    let left = &pull.request.signed.left_to_ci;
    let record_checks = record_checks || !left.is_empty();
    if merged && (record_checks || !deferred.is_empty()) {
        match crate::pulls::ci::merged_checks(&GhApi::new(creds), slug, pr.number, &git.branch)
            .await
        {
            Ok(checks) => {
                if !deferred.is_empty() {
                    output += &format!(". {}", crate::pulls::ci_decided(&deferred, &checks));
                }
                if !left.is_empty() {
                    let after = if deferred.is_empty() { ". " } else { " " };
                    output += &format!("{after}{}", crate::pulls::ci_left(left, &checks));
                }
                evidence.pull_request =
                    Some(checks).filter(|checks| record_checks && checks.has_passing_checks());
            }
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
