//! The boss's side of pull request steps: review declines and merge ready work.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail, ensure};
use tokio::sync::watch;
use tokio::task::JoinSet;

use super::merge_queue::{self, Entry};
use super::{HoldTold, Plan, RunCancellation, RunContext, SentStep, SentWork, Step, StepState};
use crate::agent::{Agent, Delivered};
use crate::audit::{AuditEntry, AuditLog, MergeHoldEvent, MergeHoldRecord};
use crate::evidence::{Evidence, EvidenceKind, sha256_hex};
use crate::github::{GithubCredentials, PlanMergeCheck, UnattendedPull};
use crate::llm::{Access, LlmTask};
use crate::profile::{GithubAuth, PlanMerge, PlanMergeQueue, Profile};
use crate::protocol::{Phase, Progress, ReadyPullRequest, Waiting};
use crate::pulls::retry::{PullRef, PullWork, Watching};
use crate::pulls::reviews::{self, DeclineDecision};
use crate::pulls::{ChecksWait, CommitStatus, set_maintenance_status};
use crate::resume::ContinuedPull;
use crate::retro::RoundKind;
use crate::tracker::GhApi;

/// How long a queued pull request waits for its folder's agent to merge the base in.
const UPDATE_WAIT: Duration = Duration::from_secs(20 * 60);
/// How often a plan marks its queued pull requests seen (see [`merge_queue::STALE`]).
const SEEN_EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct Merges {
    pulls: HashMap<String, Pull>,
    pub(super) jobs: JoinSet<Attempt>,
    queue: Queue,
    /// A ready pull request waits only because every merge is held: the plan then looks
    /// at the profile every [`merge_queue::POLL`], to go on once they're released.
    frozen_waiting: bool,
}

/// Who a step's `merge=hold` held its merge for (#1125).
pub(super) const PLANNED_HOLD: &str = "you (merge=hold)";

struct Pull {
    sent: SentStep,
    stopped: RunCancellation,
    checking: bool,
    review_note: Option<(PullRef, String)>,
    /// While its ready pull request is in its repository's merge queue.
    queued: Option<Queued>,
}

#[derive(Default)]
struct Queued {
    /// Its place in words, as the plan card shows it.
    shown: Option<String>,
    /// The head the boss asked the folder's agent to merge the base into, the base, and when.
    updating: Option<(String, String, Instant)>,
}

/// This plan's view of the profile's merge queues (see [`merge_queue`]).
#[derive(Default)]
struct Queue {
    path: Option<PathBuf>,
    /// The run's key in the queues: its ID, or a token of this plan's own.
    run: String,
    entries: Vec<Entry>,
    read_at: Option<Instant>,
    seen_at: Option<Instant>,
}

impl Queue {
    fn open(&mut self, ctx: &RunContext, profile: &Profile) {
        if self.path.is_some() {
            return;
        }
        static PLANS: AtomicU64 = AtomicU64::new(0);
        self.path = Some(profile.merge_queue_path());
        self.run = ctx.run_id.clone().unwrap_or_else(|| {
            format!(
                "plan-{}-{}-{}",
                std::process::id(),
                merge_queue::now_ms(),
                PLANS.fetch_add(1, Ordering::Relaxed)
            )
        });
    }

    /// Reads the queues again, at most every [`merge_queue::POLL`], and marks `steps` seen
    /// every [`SEEN_EVERY`].
    fn refresh(&mut self, steps: &[&str]) {
        let Some(path) = &self.path else {
            return;
        };
        if !steps.is_empty() && self.seen_at.is_none_or(|at| at.elapsed() >= SEEN_EVERY) {
            self.seen_at = Some(Instant::now());
            self.read_at = Some(Instant::now());
            match merge_queue::mark_seen(path, &self.run, steps) {
                Ok(entries) => self.entries = entries,
                Err(error) => eprintln!("could not update the merge queue: {error:#}"),
            }
        } else if self
            .read_at
            .is_none_or(|at| at.elapsed() >= merge_queue::POLL)
        {
            self.read_at = Some(Instant::now());
            self.entries = merge_queue::read(path);
        }
    }

    fn contains(&self, step: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.run == self.run && entry.step == step)
    }

    fn join(&mut self, entry: Entry) {
        let Some(path) = &self.path else {
            return;
        };
        match merge_queue::join(path, entry) {
            Ok(entries) => self.entries = entries,
            Err(error) => eprintln!("could not join the merge queue: {error:#}"),
        }
    }

    fn leave(&mut self, steps: &[&str]) {
        let Some(path) = &self.path else {
            return;
        };
        if steps.is_empty() {
            return;
        }
        match merge_queue::leave(path, &self.run, steps) {
            Ok(entries) => self.entries = entries,
            Err(error) => eprintln!("could not leave the merge queue: {error:#}"),
        }
    }

    fn is_first(&self, step: &str) -> bool {
        merge_queue::is_first(&self.entries, &self.run, step)
    }

    fn place(&self, step: &str) -> Option<String> {
        merge_queue::place(&self.entries, &self.run, step)
    }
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
    /// The head's CI passed, but it doesn't contain its base branch's current commit.
    Behind {
        head: String,
        base: String,
    },
    /// The pull request was told its merge is held or released.
    Told,
}

/// What [`try_merge`] did.
enum MergeOutcome {
    Merged,
    Behind { base: String },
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
                    queued: None,
                },
            );
        }
    }

    pub(super) fn stop(&mut self, step: &str) {
        if let Some(pull) = self.pulls.remove(step) {
            pull.stopped.request("the pull request step ended");
            if pull.queued.is_some() {
                self.queue.leave(&[step]);
            }
        }
    }

    pub(super) async fn finish(&mut self) {
        let queued: Vec<String> = self
            .pulls
            .iter()
            .filter(|(_, pull)| pull.queued.is_some())
            .map(|(step, _)| step.clone())
            .collect();
        self.queue
            .leave(&queued.iter().map(String::as_str).collect::<Vec<_>>());
        for (_, pull) in self.pulls.drain() {
            pull.stopped.request("the plan ended");
        }
        // Abort verification, but let a merge request already sent to GitHub report its result.
        while self.jobs.join_next().await.is_some() {}
    }

    /// Whether a ready pull request of this plan waits in a merge queue: the plan then
    /// looks at the queues every [`merge_queue::POLL`].
    pub(super) fn queued(&self) -> bool {
        self.pulls.values().any(|pull| pull.queued.is_some())
    }

    /// Whether the plan looks at the merge queues and the profile's merge freeze every
    /// [`merge_queue::POLL`]: a ready pull request waits in a queue, or for every merge to
    /// be released.
    pub(super) fn polls(&self) -> bool {
        self.frozen_waiting || self.queued()
    }

    /// Takes a queued pull request out of its queue when its step's progress shows it no
    /// longer waits only for its turn: it waits for a person, or a round changes its head
    /// (a CI fix, review changes, or a conflict update the boss didn't ask for). It joins
    /// again at the end once ready.
    pub(super) fn observe(&mut self, step: &str, progress: &Progress) {
        let Some(pull) = self.pulls.get_mut(step) else {
            return;
        };
        let Some(queued) = &mut pull.queued else {
            return;
        };
        let updating = queued.updating.is_some();
        let fix_round = progress
            .pull_round
            .as_ref()
            .is_some_and(|round| matches!(round.kind, RoundKind::Ci | RoundKind::Review));
        let leaves = progress.waiting == Some(Waiting::Person)
            || fix_round
            || (!updating
                && matches!(
                    progress.phase,
                    Phase::Running | Phase::Checking | Phase::Committing
                ));
        if leaves {
            pull.queued = None;
            self.queue.leave(&[step]);
            return;
        }
        if let Some((head, ..)) = &queued.updating
            && ready(progress).is_some_and(|ready| ready.head != *head)
        {
            // The update's new head: CI ran on it, so the boss checks it again.
            queued.updating = None;
        }
    }

    /// Starts the boss's work on ready pull requests: delegated reviews of declines, and
    /// merges. Returns the steps whose place in a merge queue, or merge note, changed.
    pub(super) fn start_ready(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        plan: &Plan,
        states: &BTreeMap<String, StepState>,
    ) -> Vec<String> {
        let mut changed = Vec::new();
        let Some(profile) = &ctx.owner_profile else {
            return changed;
        };
        if self.pulls.is_empty() || ctx.cancellation.requested() {
            return changed;
        }
        self.queue.open(ctx, profile);
        let queued: Vec<&str> = self
            .pulls
            .iter()
            .filter(|(_, pull)| pull.queued.is_some())
            .map(|(step, _)| step.as_str())
            .collect();
        self.queue.refresh(&queued);
        let approved = all_approved(plan, states);
        // Every merge held (#1125): ready pull requests leave their queues and wait.
        let freeze = profile
            .reload()
            .ok()
            .and_then(|p| p.config.plan_merge_freeze);
        self.frozen_waiting = false;
        for step in &plan.steps {
            // A paused pull request step isn't reviewed or merged until resumed (#1035). It
            // waits for a person, so it leaves its merge queue and joins again once resumed.
            if ctx.pauses.holds(&step.id) {
                if let Some(pull) = self.pulls.get_mut(&step.id)
                    && !pull.checking
                    && pull.queued.take().is_some()
                {
                    self.queue.leave(&[step.id.as_str()]);
                    changed.push(step.id.clone());
                }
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
            tell_hold(
                &mut self.jobs,
                ctx,
                profile,
                &step.id,
                pull.sent.task_id,
                progress,
            );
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
            // A held merge (#1125): the step keeps its pull request ready, and reviews of
            // declines go on above; the boss doesn't merge it. It leaves its merge queue, and
            // joins again at the end once released.
            if ctx.pauses.merge_hold(&step.id).is_some() || freeze.is_some() {
                self.frozen_waiting |= freeze.is_some() && ready(progress).is_some();
                if pull.queued.take().is_some() {
                    self.queue.leave(&[step.id.as_str()]);
                    changed.push(step.id.clone());
                }
                continue;
            }
            let Some(ready) = ready(progress).filter(|_| !step.merge_owner && approved) else {
                continue;
            };
            if pull.sent.merge_attempts.contains_key(&ready.head) {
                continue;
            }
            let profile = profile.reload();
            let owner = profile
                .as_ref()
                .is_ok_and(|p| p.config.plan_merge == PlanMerge::Owner);
            let strict = !owner
                && profile
                    .as_ref()
                    .is_ok_and(|p| p.config.plan_merge_queue == PlanMergeQueue::Strict);
            if !strict && pull.queued.take().is_some() {
                self.queue.leave(&[step.id.as_str()]);
                changed.push(step.id.clone());
            }
            if owner {
                continue;
            }
            let entry = queue_entry(agent, &pull.sent, ready, &self.queue.run, &step.id);
            if strict && (entry.is_some() || self.queue.contains(&step.id)) {
                let queued = pull.queued.get_or_insert_with(Queued::default);
                if let Some(entry) = entry.filter(|_| !self.queue.contains(&step.id)) {
                    self.queue.join(entry);
                }
                if let Some((head, base, asked)) = &queued.updating {
                    if *head == ready.head {
                        if asked.elapsed() < UPDATE_WAIT {
                            continue;
                        }
                        let note = format!(
                            "the boss left the merge to you: {base} moved since its CI ran, and \
                             the folder's agent didn't merge it in within {}",
                            crate::pulls::duration_words(UPDATE_WAIT)
                        );
                        pull.sent.merge_attempts.insert(ready.head.clone(), note);
                        keep(ctx, &step.id, &pull.sent);
                        pull.queued = None;
                        self.queue.leave(&[step.id.as_str()]);
                        changed.push(step.id.clone());
                        continue;
                    }
                    queued.updating = None;
                }
                // The others wait meanwhile.
                if !self.queue.is_first(&step.id) {
                    continue;
                }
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
                    strict,
                    stopped,
                    cancelled,
                )
                .await;
                let (kind, note) = match result {
                    Ok(MergeOutcome::Merged) => (AttemptKind::Merge(ready.head), String::new()),
                    Ok(MergeOutcome::Behind { base }) => (
                        AttemptKind::Behind {
                            head: ready.head,
                            base,
                        },
                        String::new(),
                    ),
                    Err(error) => {
                        let why = crate::redact::redact(&format!("{error:#}")).0;
                        (
                            AttemptKind::Merge(ready.head),
                            format!(
                                "the boss left the merge to you: {}",
                                super::cut_text(&crate::runs::one_line(&why), 500)
                            ),
                        )
                    }
                };
                Attempt {
                    step,
                    task: sent.task_id,
                    kind,
                    note,
                }
            });
        }
        for (id, pull) in &mut self.pulls {
            let Some(queued) = &mut pull.queued else {
                continue;
            };
            let mut shown = self.queue.place(id);
            if let (Some(text), Some((_, base, _))) = (&mut shown, &queued.updating) {
                text.push_str(&format!(
                    ": {base} moved since its CI ran, so the boss asked for {base} to be merged \
                     in; it keeps its place"
                ));
            }
            if queued.shown != shown {
                queued.shown = shown;
                changed.push(id.clone());
            }
        }
        changed.sort();
        changed.dedup();
        changed
    }

    pub(super) fn show_note(&self, step: &str, progress: &mut Progress) {
        let Some(pull) = self.pulls.get(step) else {
            return;
        };
        // The boss's own word on the queue, whatever the folder's agent sent.
        progress.merge_queue = pull.queued.as_ref().and_then(|q| q.shown.clone());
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
        agent: &Agent,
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
        if matches!(kind, AttemptKind::Told) {
            return None;
        }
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
                // Merged, or left to the owner: either way its turn is over.
                if pull.queued.take().is_some() {
                    self.queue.leave(&[step.as_str()]);
                }
                applies
            }
            AttemptKind::Review(pr) => {
                let applies = !note.is_empty();
                if applies {
                    pull.review_note = Some((pr, note));
                }
                applies
            }
            AttemptKind::Behind { head, base } => {
                // Not a merge attempt: the head may merge once it contains the base.
                pull.sent.merge_attempts.remove(&head);
                let update_off = match &pull.sent.work {
                    SentWork::Task { task, .. } => task
                        .pull_request
                        .as_deref()
                        .is_none_or(|ask| ask.update_off),
                    _ => true,
                };
                let left = if pull.queued.is_none() {
                    // It left the queue meanwhile, and joins again once ready.
                    None
                } else if update_off {
                    Some(format!(
                        "the boss left the merge to you: {base} moved since its CI ran, and this \
                         step doesn't merge {base} into its branch (update=off)"
                    ))
                } else if !pull
                    .sent
                    .peer_id
                    .as_deref()
                    .is_some_and(|peer| agent.ask_pull_update(peer, task))
                {
                    Some(format!(
                        "the boss left the merge to you: {base} moved since its CI ran, and the \
                         folder's agent isn't connected to merge it in"
                    ))
                } else {
                    if let Some(queued) = &mut pull.queued {
                        queued.updating = Some((head.clone(), base, Instant::now()));
                    }
                    None
                };
                let applies = left.is_some()
                    && ready_in(&states[&step]).is_some_and(|ready| ready.head == head);
                if let Some(note) = left {
                    pull.sent.merge_attempts.insert(head, note);
                    pull.queued = None;
                    self.queue.leave(&[step.as_str()]);
                }
                keep(ctx, &step, &pull.sent);
                applies
            }
            AttemptKind::Told => false,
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

/// Audits that step `step`'s merge was held (or with `held` false, released) by `by`, and
/// says so in the activity (#1125).
pub(super) fn report_hold(
    agent: &Agent,
    profile: &Profile,
    ctx: &RunContext,
    step: &str,
    held: bool,
    by: &str,
) {
    agent.report_merge_hold(
        profile,
        &MergeHoldRecord {
            ts_ms: merge_queue::now_ms(),
            merge_hold: if held {
                MergeHoldEvent::Hold
            } else {
                MergeHoldEvent::Release
            },
            by: by.to_owned(),
            run: ctx.run_id.clone(),
            step: Some(step.to_owned()),
            pull: None,
        },
    );
}

/// What the boss comments on a pull request when its merge is held, and released.
const HOLD_COMMENT: &str =
    "Merge held by the owner: the Proofkin boss doesn't merge it until the hold is released.";
const RELEASE_COMMENT: &str =
    "Hold released: the Proofkin boss merges this pull request once it is ready.";

/// Comments on step `step`'s pull request once per change of its merge hold (#1125): a
/// pull request never held hears nothing. What it was told is kept with the run's pauses,
/// so a restart doesn't comment again.
fn tell_hold(
    jobs: &mut JoinSet<Attempt>,
    ctx: &RunContext,
    profile: &Profile,
    step: &str,
    task: u64,
    progress: &Progress,
) {
    let Some(pr) = progress.pull.clone().or_else(|| {
        ready(progress).map(|ready| PullRef {
            number: ready.number,
            url: ready.url.clone(),
        })
    }) else {
        return;
    };
    let held = ctx.pauses.merge_hold(step).is_some();
    let told = ctx
        .pauses
        .merge_told(step)
        .filter(|told| told.pull == pr.url);
    if told.as_ref().map_or(!held, |told| told.held == held) {
        return;
    }
    ctx.pauses.set_merge_told(
        step,
        HoldTold {
            pull: pr.url.clone(),
            held,
        },
    );
    let Some((_, slug)) = pr.repository() else {
        return;
    };
    let (profile, step) = (profile.clone(), step.to_owned());
    jobs.spawn(async move {
        let body = if held { HOLD_COMMENT } else { RELEASE_COMMENT };
        let commented = async {
            let creds = profile.github()?;
            let data = reviews::confirmed(creds.pull_request_state(&slug, pr.number).await?)?;
            let id = data["repository"]["pullRequest"]["id"]
                .as_str()
                .context("GitHub didn't name the pull request")?
                .to_owned();
            creds.comment_on_pull_request(&id, body).await
        }
        .await;
        if let Err(error) = commented {
            eprintln!(
                "could not comment on pull request {} about its merge hold: {}",
                pr.url,
                waiting_reason(&error)
            );
        }
        Attempt {
            step,
            task,
            kind: AttemptKind::Told,
            note: String::new(),
        }
    });
}

/// The step's entry in its repository's merge queue, if its folder's agent names the
/// repository.
fn queue_entry(
    agent: &Agent,
    sent: &SentStep,
    ready: &ReadyPullRequest,
    run: &str,
    step: &str,
) -> Option<Entry> {
    let SentWork::Task { task, .. } = &sent.work else {
        return None;
    };
    let (host, slug) = repository(agent, sent, task).ok()?;
    Some(Entry::new(
        &host,
        &slug,
        ready.number,
        &ready.url,
        run,
        step,
    ))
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
    strict: bool,
    stopped: RunCancellation,
    cancelled: RunCancellation,
) -> Result<MergeOutcome> {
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
    let checked = tokio::select! {
        biased;
        _ = cancelled.cancelled() => bail!("the plan was cancelled"),
        _ = stopped.cancelled() => bail!("the step ended before the boss could merge"),
        checked = creds.check_plan_merge(&host, &slug, &ask.branch, ready, wait, strict) => checked?,
    };
    let id = match checked {
        PlanMergeCheck::Ready(id) => id,
        PlanMergeCheck::Behind { base } => return Ok(MergeOutcome::Behind { base }),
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
    .await?;
    Ok(MergeOutcome::Merged)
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
            Ok::<_, anyhow::Error>((
                creds,
                state,
                current.config.plan_merge,
                current.config.plan_merge_freeze,
            ))
        }
        .await;
        match checked {
            Ok((creds, UnattendedPull::Merged, ..)) => break (true, false, creds),
            Ok((creds, UnattendedPull::Closed, ..)) => break (false, false, creds),
            Ok((_, UnattendedPull::Waiting(why), ..)) => waiting(why.into(), Waiting::Github),
            Ok((creds, UnattendedPull::Ready { id, ready }, mode, freeze)) => {
                let approved = *approved.borrow();
                if ctx.pauses.holds(&step.id) {
                    waiting(
                        "ready to merge; paused by the plan's owner until it is resumed".into(),
                        Waiting::Person,
                    );
                } else if let Some(hold) = ctx.pauses.merge_hold(&step.id).or(freeze) {
                    waiting(
                        format!("ready to merge; held by {} until released", hold.by),
                        Waiting::Merge,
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
