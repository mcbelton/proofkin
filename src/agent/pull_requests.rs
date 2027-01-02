use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use iroh::EndpointId;
use tokio::sync::{Notify, watch};

use super::approvals::ApprovalAsk;
use super::ci_start::{CI_RESTART_SUBJECT, CiRestarts, CiStart};
use super::pull_rounds::{
    CiRound, LateFailures, MAX_HELD_LISTED, PullStatuses, PullTask, Push, ReviewHead, ReviewPoll,
    ReviewWatch, VerifiedPullTask, ci_push_note, left_failing_note, merge_wait_on,
    merged_base_note, on_heap, pull_request_progress, pull_request_wait, pull_work_basis,
    pushed_wait, review_head,
};
use super::slots::WaitKind;
use super::{Event, Inner, PullAsks, Served, TaskRun, workspace};
use crate::authorship;
use crate::evidence::{Evidence, EvidenceKind, sha256_hex, timed_out_note};
use crate::github::{GithubCredentials, Repeat, Repo, retry_transient};
use crate::llm::{Access, LlmTask};
use crate::plan::NamedWorkItem;
use crate::protocol::{Origin, Phase, Progress, PullRetryState, Waiting};
use crate::pulls::approval_need::{self, ApprovalNeeded, ApprovalReport, Look};
use crate::pulls::ci::{
    CiLimited, CiRerun, FlakeRerun, Looked, MainFailures, ReviewChecks, ReviewCi, SavedFlakes,
    StalledCi, StalledLook,
};
use crate::pulls::maintenance::{
    KeptOn, KeptReply, KeptRound, MachineStop, PushFailed, RetryRound, RetryWait, ReviewChanges,
    Stop, ThreadChanges, WorkFailed, branch_moved, why_failed,
};
use crate::pulls::peer_review::FixCheck;
use crate::pulls::reviews::{
    self, ALREADY_FIXED_IN, Actions, Ask, Decision, FIXED_IN, LeftFailing, MaintenanceRounds,
    ReviewThread,
};
use crate::pulls::{
    CheckedWork, CommitStatus, Conflict, CopilotReview, FailedCheck, Opened, PullHead,
    PullRequestAsk, PullRequests, Resumed, ReviewThreads, RoundRequest, Updated,
};
use crate::shares::Share;
use crate::worktree::{Worktree, conflicts_named};

/// How following a pull request ended.
enum FollowEnd {
    /// It merged or closed: its state then, and the signed record of the checks this agent
    /// ran on its head merged with its base when its repository has no CI (#1153), and why
    /// its description wasn't updated, if it wasn't (#4643).
    Closed(String, Option<Box<Evidence>>, Option<String>),
    /// A lessons repair's round is over (#2816): where its pull request is.
    Repaired(String),
}

fn other_threads(reviews: &ReviewThreads) -> (String, String) {
    let (people, bots) = reviews.left_alone();
    let mut ignored = match people {
        0 => String::new(),
        1 => "; 1 review thread from another account left alone".into(),
        n => format!("; {n} review threads from other accounts left alone"),
    };
    if let Some(bots) = bots {
        ignored.push_str(&format!("; {bots}"));
    }
    let held = match reviews.held.len() {
        0 => String::new(),
        1 => "; 1 review thread with another collaborator's comments left for you".into(),
        n => format!("; {n} review threads with other collaborators' comments left for you"),
    };
    (ignored, held)
}

/// A pull request step's round (`round`), unless its requester pauses the step first
/// (#1309): then `Err(true)` once it began, and dropping `round` stops its model and checks
/// and drops what it changed and hasn't committed, or `Err(false)` if the step was paused
/// before it began.
async fn unless_paused<T>(
    paused: &mut watch::Receiver<bool>,
    round: impl std::future::Future<Output = T>,
) -> Result<T, bool> {
    if *paused.borrow() {
        return Err(false);
    }
    tokio::select! {
        biased;
        true = async { paused.wait_for(|paused| *paused).await.is_ok() } => Err(true),
        done = round => Ok(done),
    }
}

/// A person's Retry of a CI fix, kept apart from an ask for another review round until the
/// step's look gets to CI: one that ends before, as when a round is paused or GitHub can't be
/// read, doesn't lose it.
#[derive(Default)]
struct CiRetry {
    /// The head whose card last promised a CI fix, which reserves Retry for it. Open review
    /// threads still have their own Address review comments action.
    head: Option<String>,
    /// The head it was asked for on.
    asked: Option<String>,
}

impl CiRetry {
    fn keep(&mut self, requested: &mut bool) {
        if self.head.is_some() && std::mem::take(requested) {
            self.asked.clone_from(&self.head);
        }
    }

    /// Whether it was asked for on `head`. Once the head moved, nothing is.
    fn take(&mut self, head: &str) -> bool {
        self.asked.take().is_some_and(|asked| asked == head)
    }
}

/// A manual review may retry on the same head and comments. File permissions stay with
/// this step's request, not the PR's retry records shared by other steps.
struct RequestedReview {
    head: String,
    comments: Vec<String>,
    allow: Vec<String>,
    /// A round began with `allow`: only its own retries may use it again.
    started: bool,
    /// A person's Retry asked for it, not only Address review comments.
    asked: bool,
}

impl RequestedReview {
    /// Whether a Retry waits for its round to begin.
    fn unanswered(&self) -> bool {
        self.asked && !self.started
    }

    fn kind(&self) -> RoundRequest {
        if !self.allow.is_empty() {
            RoundRequest::GrantedReviews
        } else if self.asked {
            RoundRequest::RetryReviews
        } else {
            RoundRequest::AddressReviews
        }
    }
}

/// A new attempt can wait for main even if the previous one needed a person. Don't
/// carry over a completed fix's work or its permission to run a model. While main's own CI
/// goes on, a no isn't final: main may yet fail the same way, so a later look compares again.
fn stalled_ci_wait(
    retry: &mut RetryRound,
    mut main: MainFailures,
    checks: &[FailedCheck],
) -> Option<String> {
    *retry = RetryRound::default();
    if !main.all() {
        retry.end_main_wait(false);
        if !main.pending() {
            retry.compared = checks.to_vec();
        }
        return None;
    }
    retry.compared = checks.to_vec();
    let note = main.wait_note();
    main.wait_for(checks.to_vec());
    retry.main = main;
    Some(crate::redact::redact(&note).0)
}

/// Waits until `events` wakes its step (#2522); forever without a subscription.
async fn events_woken(events: Option<&crate::github_events::Subscription>) {
    match events {
        Some(events) => events.woken().await,
        None => std::future::pending().await,
    }
}

/// How long a pull request step waits before it looks at `opened` again: longer while its
/// repository's GitHub events (`events`) wake it (#2522), heard here or by its requester's
/// forward (`relay`, #2803).
fn look_after(
    pulls: &dyn PullRequests,
    events: Option<&crate::github_events::Subscription>,
    relay: &Relay,
    opened: &Opened,
) -> Duration {
    let listening = events.is_some_and(|events| events.hold().listening() || relay.listening());
    pulls.poll_every(listening, &opened.url)
}

/// The events its requester's forward hears for a pull request step it gave this agent
/// (#2803): each one its subscriptions want wakes it, as one this agent's forward heard would.
/// Nothing of them is kept but what routes them, as this agent's own.
#[derive(Default)]
pub(super) struct Relay {
    state: std::sync::Mutex<RelayState>,
}

#[derive(Default)]
struct RelayState {
    /// Where the events go: the step's subscriptions, once it made them.
    targets: Vec<crate::github_events::Relayed>,
    /// Until when the requester's forward counts as listening, as it last said.
    until: Option<tokio::time::Instant>,
}

impl Relay {
    /// Sends the events to come to `targets`.
    fn to(&self, targets: Vec<crate::github_events::Relayed>) {
        self.state.lock().unwrap().targets = targets;
    }

    /// The requester said its forward listens or not (`listening`), and sent `events`: each
    /// goes to the subscriptions it is about. The step reads everything again if `reread`, or
    /// if the forward started or stopped listening, as when this agent's own connects or drops.
    pub(super) fn heard(
        &self,
        listening: bool,
        events: &[crate::github_events::GithubEvent],
        reread: bool,
    ) {
        let now = tokio::time::Instant::now();
        let mut state = self.state.lock().unwrap();
        let was = state.until.is_some_and(|until| until > now);
        state.until = listening.then(|| now + crate::protocol::PULL_EVENTS_FRESH);
        // As many as the step's two subscriptions keep.
        for event in events.iter().take(2 * crate::github_events::MAX_HEARD) {
            state.targets.iter().for_each(|target| {
                target.deliver(event);
            });
        }
        if reread || was != listening {
            state.targets.iter().for_each(|target| target.wake());
        }
    }

    /// Whether the requester's forward listens, as it said lately.
    fn listening(&self) -> bool {
        let until = self.state.lock().unwrap().until;
        until.is_some_and(|until| until > tokio::time::Instant::now())
    }

    /// Waits until the requester last said its forward listens too long ago: the step then
    /// looks sooner. Forever while it doesn't say so.
    async fn lapsed(&self) {
        loop {
            let until = self.state.lock().unwrap().until;
            let Some(until) = until else {
                return std::future::pending().await;
            };
            tokio::time::sleep_until(until).await;
            let mut state = self.state.lock().unwrap();
            if state
                .until
                .is_some_and(|until| until <= tokio::time::Instant::now())
            {
                state.until = None;
                return;
            }
        }
    }
}

/// What a paused pull request step's card says (#1035), with the round in progress it
/// stopped (`dropped`), if it stopped one (#1309).
fn paused_note(dropped: Option<&str>) -> String {
    const NO_ROUND: &str = "no review, conflict or CI round until it is resumed";
    match dropped {
        Some(round) => format!(
            "paused by the plan's owner: stopped its {round} in progress and dropped what it \
             changed and hadn't committed; {NO_ROUND}"
        ),
        None => format!("paused by the plan's owner: {NO_ROUND}"),
    }
}

/// What the pull request step that ships work `signed` for `task` adds once its pull request
/// merged, from its merged head's checks `pull`: what that CI decided for the work's checks
/// that fail without the change too, and for those it left to that CI (appended to
/// `output`); and the checks it signs, when they passed and it signs them (see
/// [`crate::pulls::signs_merged_checks`]).
fn merged_head_checks(
    signed: &Evidence,
    task: &LlmTask,
    pull: Option<crate::pulls::MergedPullRequest>,
    output: &mut String,
) -> Option<crate::pulls::MergedPullRequest> {
    let deferred = crate::pulls::deferred_checks(signed);
    if let Some(pull) = pull.as_ref().filter(|_| !deferred.is_empty()) {
        let decided = crate::pulls::ci_decided(&deferred, pull);
        *output += &format!("\n\n{decided}");
    }
    let timed_out = crate::pulls::timed_out_checks(signed);
    if let Some(pull) = pull.as_ref().filter(|_| !timed_out.is_empty()) {
        let decided = crate::pulls::ci_decided_timed_out(&timed_out, pull);
        *output += &format!("\n\n{decided}");
    }
    let left = &signed.left_to_ci;
    if let Some(pull) = pull.as_ref().filter(|_| !left.is_empty()) {
        *output += &format!("\n\n{}", crate::pulls::ci_left(left, pull));
    }
    pull.filter(|pull| pull.has_passing_checks())
        .map(|mut pull| {
            // Older requesters can't verify a job's time they don't know.
            if !task.record_ci_times {
                for check in &mut pull.checks {
                    check.millis = None;
                }
            }
            pull
        })
}

/// The CI reruns on a review round's head, and the head before it (#4940).
type ReviewEarlier = (Vec<(String, CiRerun)>, Option<String>);

/// A completed review try, including changes taken up or left for another round.
struct ReviewTry {
    based_on: String,
    pushed: Option<String>,
    summary: String,
    needs_person: bool,
    fact: Option<crate::repo_lessons::Observed>,
    changes: ReviewChanges,
    /// The tests CI said failed that still fail where it pushed (#4940).
    failing: Vec<String>,
}

/// How a try of a review round ended. All but `Done` pushed and answered nothing.
enum ReviewEnd {
    Done(Box<ReviewTry>),
    /// The round tries again on a verified merge of the base (#3959): it has no checked work
    /// to carry onto it, or goes on with work it already posted.
    Restart,
    /// Only clean merges of the base moved the head, but the work couldn't go onto it.
    BaseMerged,
    /// Something else moved the head: the new one, and who wrote it.
    HeadMoved(String),
    /// The pull request changed its base.
    Unanswered,
    /// The pull request merges into another branch than the one the commit it was to push again
    /// was made for (#4604): the next look at the pull request drops that commit.
    Retargeted,
}

fn thread_updates(changed: usize, new: usize) -> String {
    let mut updates = Vec::new();
    if changed > 0 {
        let threads = if changed == 1 { "thread" } else { "threads" };
        updates.push(format!("{changed} {threads} got new comments"));
    }
    if new > 0 {
        let threads = if new == 1 { "thread" } else { "threads" };
        updates.push(format!("{new} new {threads} appeared"));
    }
    updates.join(" and ")
}

/// The same short account goes on the card and in the round's comment (#4181).
fn review_change_note(changes: &ReviewChanges, pushed: bool, answered: bool) -> String {
    let mut notes = Vec::new();
    if !changes.continued.is_empty() {
        let changed: HashSet<_> = changes
            .continued
            .iter()
            .flat_map(|batch| batch.changed.iter().map(|thread| &thread.id))
            .collect();
        let new = changes.continued.iter().map(|batch| batch.new.len()).sum();
        let updates = thread_updates(changed.len(), new);
        let times = if changes.continued.len() == 2 {
            " twice"
        } else {
            ""
        };
        notes.push(format!(
            "{updates} while the model worked. It went on{times} in the same round."
        ));
    }
    if let Some(to) = &changes.moved_to {
        notes.push(format!("The pull request's head moved to {to}."));
    } else if changes.head_moved {
        notes.push("The pull request's head moved.".to_owned());
    }
    let left = &changes.left;
    if !left.is_empty() || (!answered && !pushed) {
        let updates = thread_updates(left.changed.len(), left.new.len());
        if !updates.is_empty() {
            notes.push(format!("{updates} while the model worked."));
        }
        match left.unavailable.len() {
            0 => {}
            1 => notes.push("1 thread was no longer available for review.".to_owned()),
            n => notes.push(format!("{n} threads were no longer available for review.")),
        }
        match left.reopened.len() {
            0 => {}
            1 => notes.push(
                "1 thread whose fix wasn't pushed is open again for the next round.".to_owned(),
            ),
            n => notes.push(format!(
                "{n} threads whose fixes weren't pushed are open again for the next round."
            )),
        }
        let action = match (pushed, answered) {
            (true, true) => "The round pushed fixes and replied only to unchanged threads.",
            (true, false) => "The round pushed its checked edits without replying.",
            (false, true) => "The round replied only to unchanged threads.",
            (false, false) => "The round pushed nothing and answered no threads.",
        };
        notes.push(action.to_owned());
        if !answered {
            notes.push("It left all open threads for the next round.".to_owned());
        } else if !updates.is_empty() {
            notes.push("It left the new comments for the next round.".to_owned());
        }
    }
    notes.join(" ")
}

/// Why a review round that already pushed or replied stops when more than clean merges of the
/// base moved its head: a person has to see what is left of its work.
fn moved_after_posting(to: &str) -> anyhow::Error {
    WorkFailed::hold(anyhow::anyhow!(
        "head moved to {to} while addressing comments"
    ))
}

/// Whether `named`, the commit an already_fixed answer for `thread` names, shows the thread
/// fixed (#1388): its full id when it is on the branch whose head is `head` and came after
/// the thread's latest comment from a person, not the commit they commented on or one of
/// its ancestors. Otherwise why not, for the reply: the answer counts as declined.
async fn shown_fixed(
    wt: &Worktree,
    thread: &ReviewThread,
    named: &str,
    head: &str,
) -> Result<Result<String, &'static str>> {
    let Some(commit) = wt.commit_on(named, head).await? else {
        return Ok(Err("isn't on this branch"));
    };
    // A thread of Copilot code review's that no person answered.
    let Some(comment) = thread.person_comment() else {
        return Ok(Ok(commit));
    };
    let after = match comment.original_commit() {
        Some(commented_on) => wt.came_after(&commit, commented_on).await?,
        None => None,
    };
    Ok(match after {
        Some(true) => Ok(commit),
        Some(false) => Err("predates the comment"),
        // GitHub didn't say which commit the comment was made on, or it isn't in this clone.
        None => Err("isn't shown to come after the comment"),
    })
}

/// A review round's checked work `result` on the pull request's head `tip`, kept for the
/// round's later tries until it ends (#1588): its commit if it fixed a thread, built on
/// `merged` (the base merged in first) or the head, and its reply to each of `threads`.
/// `trusted`: the GitHub logins of this agent and its trusted peers, which its development
/// fact says wrote its fixed threads, or not (#2462). `fixes_tests`: the round fixes failed
/// tests too (#4940), so its commit may fix only them.
#[allow(clippy::too_many_arguments)]
pub(super) async fn kept_review(
    wt: &Worktree,
    tip: &PullHead,
    pull: &str,
    key: &iroh::SecretKey,
    base: Option<&str>,
    threads: &[&ReviewThread],
    merged: Option<String>,
    result: VerifiedPullTask,
    access: Access,
    trusted: &[String],
    fixes_tests: bool,
) -> Result<KeptRound> {
    let fixed_count = result
        .answers
        .iter()
        .filter(|a| a.answer == Decision::Fixed)
        .count();
    // A thread counts as already fixed only if the commit its answer names is on the pull
    // request's branch and came after the thread's latest comment from a person; otherwise
    // it is declined, saying why, and stays open for a person.
    let mut shown = Vec::with_capacity(result.answers.len());
    for (thread, answer) in threads.iter().zip(&result.answers) {
        shown.push(match answer.answer {
            Decision::AlreadyFixed => {
                let shown = shown_fixed(wt, thread, answer.named_commit(), &tip.commit).await?;
                // An edit the policy refused waits for a person, whatever the commit shows.
                Some(shown).filter(|shown| shown.is_err() || answer.refusal.is_none())
            }
            Decision::Fixed | Decision::Declined => None,
        });
    }
    let already_count = shown
        .iter()
        .filter(|shown| matches!(shown, Some(Ok(_))))
        .count();
    let declined_count = result.answers.len() - fixed_count - already_count;
    let addressed = if already_count == 0 {
        format!("Addressed review comments: {fixed_count} fixed, {declined_count} declined")
    } else {
        format!(
            "Addressed review comments: {fixed_count} fixed, {already_count} already fixed, \
             {declined_count} declined"
        )
    };
    let fixes_ci = fixes_tests && wt.changes_tree(&result.tree).await?;
    let commit = if fixed_count > 0 || fixes_ci {
        let message = authorship::with_trailers("Address review comments", &result.ai);
        Some(wt.commit_pull_changes(&result.tree, &message).await?)
    } else {
        None
    };
    // The threads its fix fixed, a development fact for the boss once it is pushed (#1550).
    let fact = match &commit {
        Some(commit) if fixed_count > 0 => {
            let fixed: Vec<&ReviewThread> = threads
                .iter()
                .zip(&result.answers)
                .filter(|(_, answer)| answer.answer == Decision::Fixed)
                .map(|(thread, _)| *thread)
                .collect();
            let by_trusted = fixed
                .iter()
                .all(|thread| thread.written_by_trusted(trusted));
            let fixed = fixed.iter().map(|thread| thread.lesson_thread()).collect();
            let files = wt.pull_changed_files(commit).await.unwrap_or_default();
            Some(crate::repo_lessons::Observed::review(fixed, commit, &files).trusted(by_trusted))
        }
        _ => None,
    };
    let mut fixed = Vec::new();
    let mut already = Vec::new();
    let mut declined = Vec::new();
    let mut replies = Vec::with_capacity(threads.len());
    for ((thread, answer), shown) in threads.iter().zip(result.answers).zip(shown) {
        let location = thread.location();
        let reply = answer.reply.trim();
        // A person's thread is resolved only for a pushed fix or a commit on the branch that
        // came after their comment.
        let (body, resolve) = match (answer.answer, shown) {
            (Decision::Fixed, _) => {
                fixed.push(location);
                let short: String = commit
                    .as_deref()
                    .expect("fixed answers have a commit")
                    .chars()
                    .take(7)
                    .collect();
                (format!("{FIXED_IN}{short}`: {reply}"), true)
            }
            (Decision::AlreadyFixed, Some(Ok(on_branch))) => {
                already.push(location);
                let check = answer
                    .check
                    .as_deref()
                    .unwrap_or_default()
                    .replace('`', "'");
                (
                    format!(
                        "{ALREADY_FIXED_IN}{}`, as `{}` shows: {reply}",
                        &on_branch[..7],
                        check.trim(),
                    ),
                    true,
                )
            }
            (_, not_shown) => {
                declined.push(location);
                // An already_fixed answer whose commit doesn't show the thread fixed.
                let why = match not_shown {
                    Some(Err(why)) => format!(" (commit `{}` {why})", answer.named_commit()),
                    _ => String::new(),
                };
                (
                    format!("Not changed: {reply}{why}"),
                    thread.copilot && answer.refusal.is_none(),
                )
            }
        };
        // The model's words: through the outbound filter (#2711), read as they are posted.
        let mut body = crate::redact::redact(&crate::outbound::filtered(&body)).0;
        if !resolve {
            answer.mark_refusal(thread, pull, key, &mut body);
        }
        replies.push(KeptReply {
            thread: (*thread).clone(),
            // A reply that resolves its thread says so (#3363): a comment after it is new.
            body: if resolve {
                reviews::resolving_body(&body)
            } else {
                body
            },
            resolve,
            replied: false,
            resolved: false,
            checked: false,
            answered: false,
            followed_up: false,
            dropped: false,
        });
    }
    let mut report = result.details;
    if let (Some(merge), Some(_)) = (&merged, &commit) {
        report += &merged_base_note(base, merge);
    }
    if !fixed.is_empty() {
        report += &format!("\n\nFix locations: {}.", conflicts_named(&fixed));
    }
    if !already.is_empty() {
        report += &format!(
            "\n\nAlready fixed on the branch: {}.",
            conflicts_named(&already)
        );
    }
    if !declined.is_empty() {
        report += &format!("\n\nDeclined: {}.", conflicts_named(&declined));
    }
    Ok(KeptRound {
        head: tip.commit.clone(),
        check: None,
        merged,
        commit,
        pushed: false,
        access,
        status: addressed,
        report,
        replies,
        fact,
        late: None,
        unpushed: None,
        failing: None,
    })
}

impl Inner {
    /// Runs pull request step `task` from `from` (see [`crate::pulls`]): opens the pull
    /// request from the branch an earlier task of `from`'s committed to in this folder (or
    /// finds the one opened for it before), asks the step's reviewers to review one it
    /// opened, and follows it until it is merged (done) or closed (failed), saying where it
    /// is. Model and branch maintenance take a slot, not the wait for it to merge.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn open_pull_request(
        self: &Arc<Self>,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: &LlmTask,
        ask: &PullRequestAsk,
        origin: Option<&Origin>,
        run: &mut TaskRun,
    ) -> Result<Served> {
        let pulls = self
            .pulls
            .clone()
            .ok_or_else(|| anyhow!("{} doesn't open pull requests", self.name))?;
        let (ctx, share) = self.admit_task(id, task, run)?;
        let repo = self.repo_now(&share);
        if !share.pull_requests {
            bail!(
                "folder '{}' on {} doesn't take pull request steps; its owner allows them with: proofkin share pull-requests {}",
                share.name,
                self.name,
                share.name
            );
        }
        if !share.worktrees || ctx.access < Access::WorkspaceWrite {
            bail!(
                "a pull request step needs edit access in a folder shared with --worktrees; {from} has {} in '{}' on {}",
                ctx.access,
                share.name,
                self.name
            );
        }
        let CheckedWork { signed, resume } = if let Some(lessons) = &ask.lessons {
            CheckedWork {
                signed: self.check_lessons_ask(id, task_id, ask, lessons)?,
                resume: None,
            }
        } else if let Some(takeover) = &ask.takeover {
            let signed = &takeover.signed;
            signed
                .verify_record()
                .context("the original work doesn't verify")?;
            if signed.kind != EvidenceKind::Task
                || signed.requester_id != id.to_string()
                || !crate::pulls::task_branch_ok(&ask.branch)
                || !signed.git.as_ref().is_some_and(|git| {
                    git.branch == ask.branch && git.commit.as_ref() == Some(&ask.commit)
                })
            {
                bail!("the pull request isn't for this requester's signed work");
            }
            CheckedWork {
                signed: signed.clone(),
                resume: None,
            }
        } else {
            crate::pulls::check_own_work(
                &share.path,
                ask,
                &id.to_string(),
                &self.endpoint.id().to_string(),
            )
            .await?
        };
        // Its rounds run on the provider of that work, which only the record says for sure.
        if let Some(message) = self.rounds_shell_refusal(task, ctx.access, signed.provider) {
            self.uncount(id, run);
            return Err(anyhow::Error::new(crate::audit::Refusal {
                by: "powershell",
                message,
            }));
        }
        run.granted = Some(ctx.access);
        let _awake = self.peer_task_in_progress();
        let _ = self.events.send(Event::TaskReceived {
            from: from.to_owned(),
            task_id,
            provider: task.provider,
            origin: origin.cloned(),
            team: false,
        });
        let work = async {
            let waiting = self.wait_outside(id, task_id, WaitKind::Github);
            // Only the sign-offs that check out go on the pull request.
            let mut checked = ask.clone();
            checked.signoffs.retain(|s| s.checks_out(&id.to_string()));
            let left_out = ask.signoffs.len() - checked.signoffs.len();
            // The labels it adds once it opens it, and those it can't add.
            let (labels, mut unlabeled) = crate::pulls::labels_to_add(&checked);
            // Who asked, by the GitHub account they proved (#1204), and who did the work (#1208).
            let github = {
                let live = self.trust.lock().unwrap();
                match &self.repo_access {
                    Some(access) => access.trust_now(&live).proven_github(id),
                    None => live.proven_github(id),
                }
            };
            let model = authorship::commit_model(&share.path, &ask.commit).await;
            // The name its owner gave themselves, as it said it (#1890): the description shows
            // it only beside its name on this agent's allowlist, which says who asked.
            let display_name = self
                .peers
                .lock()
                .unwrap()
                .get(id)
                .and_then(|peer| peer.display_name.clone());
            let mut asked = crate::pulls::Asked {
                by: from.to_owned(),
                display_name,
                run: origin.and_then(|o| o.run.clone()),
                plan: origin.and_then(|o| o.plan),
                step: origin.and_then(|o| o.step.clone()),
                approval: None,
                github,
                done_by: Some(crate::pulls::DoneBy::of(&signed, model)),
                // Set by `ProfilePulls::open` on GitHub only, whose description names it.
                work_item: None,
                // Its plan's `supersedes:` (#2529), which its description names.
                supersedes: ask.supersedes.clone(),
                opening_timeouts: resume
                    .as_ref()
                    .map(|resumed| resumed.opening_timeouts.clone())
                    .unwrap_or_default(),
            };
            // Its owner approves each one first, unless an earlier try opened it already.
            if share.pull_request_approval
                && ask.takeover.is_none()
                && ask.lessons.is_none()
                && resume.is_none()
                && pulls.find(&share.name, &checked).await?.is_none()
            {
                waiting.set(WaitKind::Owner);
                self.send_progress(
                    id,
                    task_id,
                    Progress {
                        waiting: Some(Waiting::Signoff),
                        ..Progress::new(
                            Phase::PullRequest,
                            format!(
                                "waiting for {} to approve opening the pull request from {}",
                                self.name, ask.branch
                            ),
                        )
                    },
                );
                let mut text = format!(
                    "{from} asks you to open a pull request in '{}' with your GitHub account, with work this agent did for them:\n\n- Title: {}\n- Branch: `{}` (commit `{}`): the GitHub card's task branches can show its changes\n",
                    share.name,
                    checked.title,
                    checked.branch,
                    checked.commit.chars().take(12).collect::<String>()
                );
                if !checked.signoffs.is_empty() {
                    text += &format!(
                        "- Sign-offs it lists: {}\n",
                        checked
                            .signoffs
                            .iter()
                            .map(|s| format!("{} ({})", s.evidence.signer, s.step))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                if !checked.reviewers.is_empty() {
                    let named: Vec<String> = checked
                        .reviewers
                        .iter()
                        .map(|name| match crate::pulls::azure_reviewer(name) {
                            Some((user, true)) => format!("{user} (required)"),
                            _ => name.clone(),
                        })
                        .collect();
                    text += &format!("- Asked to review: {}\n", named.join(", "));
                }
                if !labels.is_empty() {
                    text += &format!("- Labels it adds: {}\n", labels.join(", "));
                }
                if !task.issues.is_empty() {
                    text += &format!("- It closes: {}\n", task.issues.join(", "));
                }
                if checked.draft {
                    text += "- Opens as a draft\n";
                }
                if checked.description.is_some() {
                    text +=
                        "- Its description starts with the one the plan's last model step wrote\n";
                }
                text += "\nApproving pushes the branch and opens the pull request, which says you approved it.";
                let answer = self
                    .ask_own_user(ApprovalAsk {
                        title: format!("Open a pull request in {} for {from}?", share.name),
                        text,
                        ..ApprovalAsk::default()
                    })
                    .await?;
                let note = answer
                    .output
                    .split_once(": ")
                    .map(|(_, note)| note.trim().to_owned())
                    .unwrap_or_default();
                if !answer.ok {
                    bail!(
                        "{} didn't approve opening the pull request{}",
                        self.name,
                        if note.is_empty() {
                            String::new()
                        } else {
                            format!(": {note}")
                        }
                    );
                }
                asked.approval = Some(crate::pulls::OwnerApproval {
                    by: self.name.clone(),
                    note,
                });
                waiting.set(WaitKind::Github);
            }
            if ask.takeover.is_none() && ask.lessons.is_none() {
                self.send_progress(
                    id,
                    task_id,
                    Progress::new(
                        Phase::PullRequest,
                        format!("opening the pull request from {}", ask.branch),
                    ),
                );
            }
            let mut head = resume
                .as_ref()
                .map_or_else(|| ask.commit.clone(), |resumed| resumed.head.clone());
            let opened = if let Some(lessons) = &ask.lessons {
                let (opened, fetched) = self
                    .adopt_lessons_pull(pulls.as_ref(), id, task_id, &share, ask, lessons)
                    .await?;
                head = fetched;
                opened
            } else if let Some(takeover) = &ask.takeover {
                let (opened, fetched) = self
                    .adopt_pull_request(pulls.as_ref(), id, task_id, &share, ask, takeover)
                    .await?;
                // This agent may have opened it itself, before the run was resumed.
                asked.opening_timeouts =
                    Updated::opening_timeouts(&share.path, &ask.branch, &ask.commit, &fetched)
                        .await?;
                head = fetched;
                opened
            } else if let Some(Resumed { head, number, .. }) = &resume {
                let mut at_tip = checked.clone();
                at_tip.commit.clone_from(head);
                pulls
                    .find(&share.name, &at_tip)
                    .await?
                    .filter(|pr| pr.number == *number)
                    .with_context(|| {
                        format!("couldn't find the pull request #{number} this step updated")
                    })?
            } else if pulls.opens_on_merge(&share.name) {
                let (opened, merged) = Box::pin(self.open_on_latest_base(
                    pulls.as_ref(),
                    id,
                    task_id,
                    &share,
                    ctx.access,
                    &signed,
                    (&checked, &task.issues, &mut asked),
                    &run.leftovers,
                ))
                .await?;
                head = merged;
                opened
            } else {
                pulls
                    .open(&share.name, &checked, &task.issues, &asked)
                    .await?
            };
            let warning = timed_out_note(&asked.opening_timeouts);
            if let Some(served) = self.served.lock().unwrap().running.get_mut(&(*id, task_id)) {
                served.opening_warning = warning.as_deref().map(Into::into);
            }
            if opened.state == "OPEN" {
                self.send_progress(
                    id,
                    task_id,
                    Progress {
                        pull: Some((&opened).into()),
                        ..pull_request_progress(&opened, "is open")
                    },
                );
            }
            // Its labels go on once, when it is opened, so that the workflows that run on them
            // run before the merge; one an earlier try opened isn't labeled again.
            let mut labeled = Vec::new();
            if opened.existed {
                unlabeled.clear();
            } else if !labels.is_empty() {
                self.send_progress(
                    id,
                    task_id,
                    Progress::new(
                        Phase::PullRequest,
                        format!(
                            "labeling pull request #{} with {}",
                            opened.number,
                            labels.join(", ")
                        ),
                    ),
                );
                match pulls.add_labels(&share.name, opened.number, &labels).await {
                    Ok(()) => labeled = labels,
                    Err(e) => {
                        let why = format!("{e:#}");
                        unlabeled.extend(labels.into_iter().map(|label| (label, why.clone())));
                    }
                }
            }
            // Reviewers are asked once, when it is opened: asking again would ask those who
            // reviewed it already to review it again.
            let mut reviews = Vec::new();
            if !opened.existed {
                let (logins, not) = crate::pulls::reviewers_to_ask(&checked);
                if !logins.is_empty() {
                    self.send_progress(
                        id,
                        task_id,
                        Progress::new(
                            Phase::PullRequest,
                            format!(
                                "asking {} to review pull request #{}",
                                logins
                                    .iter()
                                    .map(|login| crate::pulls::reviewer_name(login))
                                    .collect::<Vec<_>>()
                                    .join(", "),
                                opened.number
                            ),
                        ),
                    );
                    reviews = pulls
                        .request_reviews(&share.name, opened.number, &logins)
                        .await;
                }
                reviews.extend(not);
            }
            let reviewing: Vec<&str> = reviews
                .iter()
                .filter(|r| r.not_asked.is_none())
                .map(|r| r.login.as_str())
                .collect();
            let followed = on_heap(|| {
                self.follow_pull_request(
                    pulls.as_ref(),
                    id,
                    task_id,
                    &share,
                    &opened,
                    ask,
                    &task.issues,
                    &signed,
                    head,
                    &reviewing,
                    ask.retry_profile.as_deref().unwrap_or(from),
                    &run.leftovers,
                )
            })
            .await;
            drop(waiting);
            let (state, without_ci, not_updated) = match followed? {
                FollowEnd::Closed(state, without_ci, not_updated) => {
                    (state, without_ci.map(|record| *record), not_updated)
                }
                FollowEnd::Repaired(note) => {
                    return Ok(self.lessons_repaired(id, task_id, &share, task, &opened, &note));
                }
            };
            let merged = state == "MERGED";
            let plural =
                |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
            let mut with = Vec::new();
            if opened.proof {
                with.push("its signed proof".to_owned());
            }
            if !opened.existed && !checked.signoffs.is_empty() {
                with.push(plural(checked.signoffs.len(), "sign-off"));
            }
            let mut notes = Vec::new();
            if left_out > 0 {
                notes.push(format!(
                    "{} left out: {}",
                    plural(left_out, "sign-off"),
                    if left_out == 1 {
                        "its record doesn't check out"
                    } else {
                        "their records don't check out"
                    }
                ));
            }
            if let Some(takeover) = &ask.takeover {
                notes.push(takeover.note(&self.name));
            } else if opened.existed {
                notes.push(
                    if asked.step.is_some() {
                        "an earlier try of this step opened it"
                    } else {
                        "it was opened before, from the same work"
                    }
                    .to_owned(),
                );
            }
            if let Some(approval) = &asked.approval {
                notes.push(format!("{} approved opening it", approval.by));
            }
            // One an earlier try opened has its note in the clone: this try didn't write it.
            notes.extend(if opened.existed && ask.lessons.is_none() {
                crate::pulls::body::kept_note(&share.path, ask).await
            } else {
                opened.description_note.clone()
            });
            notes.extend(not_updated);
            let mut output = format!(
                "Pull request #{} {}: {}\n\nIt has the work of branch `{}` (commit `{}`){}{}.{}",
                opened.number,
                if merged {
                    "was merged"
                } else {
                    "was closed without being merged"
                },
                opened.url,
                ask.branch,
                ask.commit.chars().take(12).collect::<String>(),
                if with.is_empty() {
                    String::new()
                } else {
                    format!(", with {}", with.join(" and "))
                },
                notes.iter().map(|n| format!("; {n}")).collect::<String>(),
                crate::pulls::reviews_text(&reviews)
            );
            output += &crate::pulls::labels_text(&labeled, &unlabeled);
            for grant in self
                .granted_rounds(pulls.as_ref(), id, task_id, &share, &opened, ask)
                .await
            {
                output += &format!("\n\n{grant}");
            }
            if let Some(warning) = warning {
                output += &format!("\n\n⚠️ {warning}");
            }
            if let Some(record) = without_ci.as_ref().filter(|_| merged) {
                output += &format!(
                    "\n\nThis repository has no CI: it merged on {}.",
                    crate::pulls::checks_without_ci(record, &self.name)
                );
            }
            let mut evidence = Evidence::new(
                EvidenceKind::Task,
                &self.name,
                self.endpoint.id(),
                *id,
                task_id,
            );
            evidence.share = Some(share.name.clone());
            evidence.repo = repo;
            evidence.prompt_sha256 = sha256_hex(task.prompt.as_bytes());
            evidence.checks = asked.opening_timeouts;
            if merged
                && (crate::pulls::signs_merged_checks(&signed, task.record_pull_request_checks)
                    || crate::pulls::signs_merged_checks(&evidence, false))
            {
                match pulls
                    .merged_evidence(&share.name, opened.number, &ask.branch)
                    .await
                {
                    Ok(pull) => {
                        if let Some(pull) = &pull
                            && !evidence.checks.is_empty()
                        {
                            let left = crate::pulls::timed_out_checks(&evidence);
                            output += &format!("\n\n{}", crate::pulls::ci_left(&left, pull));
                        }
                        evidence.pull_request =
                            merged_head_checks(&signed, task, pull, &mut output);
                    }
                    Err(error) => {
                        let detail = crate::redact::redact(&format!("{error:#}")).0;
                        output += &format!(
                            " Couldn't verify the merged head's checks: {}",
                            crate::runs::one_line(&detail)
                        );
                    }
                }
            }
            let evidence = evidence.sign(&output, self.endpoint.secret_key());
            Ok(Served {
                ok: merged,
                output,
                evidence,
                patch: None,
                stopped: None,
                model: None,
                fallback: None,
                failed_sign_ins: None,
                usage: None,
                timing: Vec::new(),
                answer: None,
            })
        };
        let agent = Arc::clone(self);
        let peer = *id;
        let report = move |text| {
            agent.send_progress(&peer, task_id, Progress::new(Phase::PullRequest, text));
        };
        crate::github::PUSH_PROGRESS
            .scope(Box::new(report), work)
            .await
    }

    /// Opens step `task_id`'s pull request from `ask.branch` (see [`PullRequests::open`]) with
    /// the latest commit of its base merged into the branch's signed commit right before the
    /// push (#2804), as the pull request's rounds push theirs: CI then builds what the merge
    /// queue merges. A branch an earlier try pushed with such a merge goes on from it. The
    /// merge's checks run as a round's do ([`Inner::merge_base_before_push`]); the step opens
    /// from the signed commit when it leaves the base out, or can't merge it, and its comment
    /// on the pull request says why. It answers the pull request and its head.
    #[allow(clippy::too_many_arguments)]
    async fn open_on_latest_base(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        access: Access,
        signed: &Evidence,
        (ask, issues, asked): (&PullRequestAsk, &[String], &mut crate::pulls::Asked),
        leftovers: &workspace::Leftovers,
    ) -> Result<(Opened, String)> {
        // One an earlier try opened from the branch as it is needs no merge.
        if let Some(found) = pulls.find(&share.name, ask).await? {
            return Ok((found, ask.commit.clone()));
        }
        let (repo, creds) = pulls.merge_repository(&share.name).await?;
        let base = repo.branch.clone();
        let mut wt = Worktree::for_pull_request(
            &repo.path,
            &self.worktrees_dir.join(&share.name),
            &ask.branch,
            &ask.commit,
        )
        .await?;
        wt.commit_as_owner(self.commit_author.as_deref(), &share.name)
            .await;
        let _workspace = self.workspaces.worktree(&wt.path, leftovers);
        let merged = async {
            let mut on = ask.commit.clone();
            if let Ok(pushed) = creds.fetch_pr_branch(&repo, &ask.branch).await
                && pushed != ask.commit
            {
                let latest = creds.fetch_pr_branch(&repo, &base).await?;
                if wt.is_plain_merge_on(&pushed, &ask.commit, &latest).await? {
                    // An earlier try may have opened the pull request at that merge, though
                    // its answer was lost: the step goes on with that one.
                    let at_pushed = PullRequestAsk {
                        commit: pushed.clone(),
                        ..ask.clone()
                    };
                    if let Some(found) = pulls.find(&share.name, &at_pushed).await? {
                        asked.opening_timeouts = Updated::opening_timeouts(
                            &repo.path,
                            &ask.branch,
                            &ask.commit,
                            &pushed,
                        )
                        .await?;
                        return Ok(Err((found, pushed)));
                    }
                    on = pushed;
                }
            }
            let mut retry = RetryRound::default();
            let late = loop {
                let (current, active) = self
                    .pull_update_access(id, share)
                    .map_err(WorkFailed::hold)?;
                let result = Box::pin(self.merge_base_before_push(
                    id,
                    task_id,
                    Push::Opening(&mut retry.loaded),
                    access.min(current),
                    &active,
                    &mut wt,
                    signed,
                    (&repo, &creds),
                    Some(&base),
                    &on,
                    None,
                    None,
                    &mut retry.passed_trees,
                    pulls.maintenance_check_timeout(),
                ))
                .await;
                match result {
                    Err(error) if retry.defer(&error, pulls) => {
                        let wait = retry.scheduled();
                        self.send_progress(
                            id,
                            task_id,
                            Progress {
                                waiting: Some(Waiting::Retry),
                                ..Progress::new(Phase::Checking, wait.message())
                            },
                        );
                        tokio::time::sleep(wait.remaining()).await;
                    }
                    other => break other?,
                }
            };
            // The merge an earlier try pushed keeps what timed out checking it, unless a newer
            // merge on it was checked now.
            asked.opening_timeouts = if late.commit.is_none() && on != ask.commit {
                Updated::opening_timeouts(&repo.path, &ask.branch, &ask.commit, &on).await?
            } else {
                late.timed_out
            };
            let head = late.commit.or((on != ask.commit).then_some(on));
            Ok::<_, anyhow::Error>(Ok((head, late.note)))
        }
        .await;
        let (head, note) = match merged {
            Ok(Ok(merged)) => merged,
            Ok(Err((found, head))) => {
                // A later resume of the step goes on from that merge (see `check_own_work`).
                if let Err(error) =
                    Self::record_pull_update(&wt, found.number, &ask.commit, &head).await
                {
                    eprintln!(
                        "couldn't advance the local branch of pull request #{}: {error:#}",
                        found.number
                    );
                }
                return Ok((found, head));
            }
            Err(error) if error.is::<MachineStop>() || error.is::<WorkFailed>() => {
                return Err(error);
            }
            Err(error) => {
                let why = crate::runs::one_line(&format!("{error:#}"));
                (
                    None,
                    Some(format!("Couldn't merge {base} before opening: {why}")),
                )
            }
        };
        if let Some(note) = &note {
            self.send_progress(
                id,
                task_id,
                Progress::new(Phase::PullRequest, crate::redact::redact(note).0),
            );
        }
        // Recorded before the push too: a try that stops before it records the pull request
        // leaves the next one what timed out.
        if let Some(head) = &head
            && !asked.opening_timeouts.is_empty()
        {
            let record = serde_json::to_string(&Updated {
                branch: ask.branch.clone(),
                signed: ask.commit.clone(),
                number: 0,
                opening_timeouts: asked.opening_timeouts.clone(),
            })?;
            wt.note_under(crate::worktree::PR_UPDATES_REF, head, &record)
                .await
                .context("recording the checks left to CI")?;
        }
        let (opened, at_head) = pulls
            .open_at(&share.name, ask, issues, asked, head.as_deref())
            .await?;
        let merged = head.is_some();
        let head = head.filter(|_| at_head);
        if head.is_none() {
            asked.opening_timeouts.clear();
        }
        // Its comment says why it left the base out too; not what it said of a merge the pull
        // request didn't open at.
        let mut said = if merged && head.is_none() {
            String::new()
        } else {
            note.unwrap_or_default()
        };
        // A later resume of the step goes on from the merge (see `check_own_work`).
        if let Some(head) = &head
            && let Err(error) =
                Self::record_pull_update(&wt, opened.number, &ask.commit, head).await
        {
            said += &format!(" Couldn't advance the local branch: {error:#}");
        }
        let head = head.unwrap_or_else(|| ask.commit.clone());
        if !opened.existed && !said.is_empty() {
            let said = crate::redact::redact(said.trim()).0;
            let commented = async {
                let status = pulls.status(&share.name, opened.number).await?;
                let tip = status.head.context("GitHub didn't report its head")?;
                pulls.comment(&share.name, &tip.id, &said).await
            }
            .await;
            if let Err(error) = commented {
                eprintln!(
                    "couldn't comment on pull request #{}: {error:#}",
                    opened.number
                );
            }
        }
        Ok((opened, head))
    }

    /// Follows the pull request until it merges or closes: its state then, and the signed
    /// record of the checks this agent ran on its head merged with its base when its
    /// repository has no CI and the folder lets the boss merge on them (#1153).
    #[allow(clippy::too_many_arguments)]
    async fn follow_pull_request(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        ask: &PullRequestAsk,
        closes: &[String],
        signed: &Evidence,
        mut head: String,
        reviewing: &[&str],
        boss: &str,
        leftovers: &workspace::Leftovers,
    ) -> Result<FollowEnd> {
        if matches!(opened.state.as_str(), "MERGED" | "CLOSED") {
            return Ok(FollowEnd::Closed(opened.state.clone(), None, None));
        }
        let retry_signal = Arc::new(Notify::new());
        // Set by the boss's merge queue: merge the base in, though GitHub reports no conflict;
        // and by Run CI again (#1367).
        let asks = Arc::new(PullAsks::default());
        let workers = ask.workers(self.endpoint.id());
        // The boss's lessons pull request it repairs (#2816), whose rounds are checked first.
        *asks.lessons.lock().unwrap() = ask.lessons.as_deref().cloned();
        // The round in progress where the step moved from, which goes on here (#1600).
        let mut carried = None;
        if let Some(takeover) = &ask.takeover
            && let Some(round) = &takeover.round
        {
            carried = round.pending.map(|request| (request, round.head.clone()));
            // A request whose round a failed sign-in stopped comes with its work (#4476).
            if carried.is_none() || !round.patch.is_empty() {
                let round = crate::pulls::MovedRound {
                    pending: None,
                    ..(**round).clone()
                };
                *asks.handed.lock().unwrap() = Some((takeover.from.clone(), round));
            }
        }
        // It comes back without the work a failed sign-in had it leave here (#4476).
        if let Some(left) = self.round_left(id, &opened.url) {
            let left = (self.name.clone(), left);
            asks.handed.lock().unwrap().get_or_insert(left);
        }
        self.served.lock().unwrap().pulls.insert(
            (*id, task_id),
            (opened.into(), Arc::clone(&retry_signal), Arc::clone(&asks)),
        );
        // Its run's work item in Azure Boards (#1891): linked now, before its card says what it
        // waits for; why it couldn't be, if it couldn't. Each check of the link is an az call:
        // a poll checks it again only while a branch policy that checks for linked work items
        // hasn't approved the pull request, else once `work_item_check` went by.
        let mut unlinked = match &ask.work_item {
            Some(item) => self
                .link_work_item(pulls, id, task_id, share, opened, item, false)
                .await
                .err(),
            None => None,
        };
        let mut link_checked = tokio::time::Instant::now();
        let mut description = crate::pulls::body::Updates::default();
        let mut skill_sizes = crate::pulls::skill_sizes::SkillSizes::default();
        self.send_progress(
            id,
            task_id,
            Progress {
                waiting: Some(Waiting::Github),
                ..Progress::new(
                    Phase::PullRequest,
                    format!(
                        "pull request #{} is open{}: waiting for it to be merged ({})",
                        opened.number,
                        if reviewing.is_empty() {
                            String::new()
                        } else {
                            format!(", with a review asked of {}", reviewing.join(", "))
                        },
                        opened.url
                    ),
                )
            },
        );
        // The boss that merges it on its own once it's green, if it does.
        let merger = ask.boss_merges.then_some(boss);
        // Its boss's switch asks Copilot here only when the boss is this owner's own peer:
        // another person's would have this owner's account pay for the review (#1282).
        let boss_copilot = ask.copilot_review && self.owns_peer(id);
        let report = |previous: &mut String, note: &str, waiting: Waiting| {
            if previous != note {
                self.pull_wait(id, task_id, opened, note, waiting);
                *previous = note.to_owned();
            }
        };
        let mut copilot = self
            .pull_copilot(
                pulls,
                id,
                task_id,
                share,
                opened,
                (!opened.existed).then_some(&head),
                boss_copilot,
            )
            .await;
        let mut copilot_head = head.clone();
        let mut copilot_done = None;
        let mut unasked_push = false;
        let mut tried: HashMap<(String, String), RetryRound> = HashMap::new();
        // Heads whose CI this step cancelled, or tried to, because they conflicted.
        let mut cancelled_heads: HashSet<String> = HashSet::new();
        let mut round_watch: Option<std::sync::Arc<tokio::sync::Mutex<MaintenanceRounds>>> = None;
        let mut review_note = String::new();
        let mut ci_note = String::new();
        // This head's logs, kept only until its comparison with main is settled.
        let mut comparing = StalledCi::default();
        let mut last_wait = String::new();
        let mut last_actions = Actions::default();
        let mut offer = crate::check_history::now_ms();
        let mut offered_head = String::new();
        let mut ready_sent = None;
        // What it still needs approved (#1126), and what its card was last sent of it.
        let mut approvals_watch =
            crate::pulls::approvals::Watch::new(&head, reviewing, crate::check_history::now_ms());
        approvals_watch.ask_people(ask.people);
        let mut approvals: Option<crate::pulls::approvals::Approvals> = None;
        let mut approvals_sent: Option<crate::pulls::approvals::Approvals> = None;
        // What a message that asks for an approval says of the pull request (#4783).
        let mut approval_facts = approval_need::ReadFacts::default();
        // The review threads its card last listed for a person (#1213).
        let mut held_sent: Vec<crate::protocol::HeldReview> = Vec::new();
        // The base branch's merge rules (#2496): read once the pull request is open, and again
        // while GitHub says its merge is blocked; what of them couldn't be read, as last
        // logged; and the unmet ones its card was last sent.
        let mut base_rules: Option<crate::pulls::merge_rules::MergeRules> = None;
        let mut rules_read = false;
        let mut rules_unreadable: Vec<String> = Vec::new();
        let mut rules_sent: Vec<crate::protocol::MergeRule> = Vec::new();
        let mut fix_checks_sent: Vec<FixCheck> = Vec::new();
        // The merge method its card was last sent.
        let mut method_sent: Option<Box<str>> = None;
        let plan_reviewers: Vec<String> = crate::pulls::reviewers_to_ask(ask)
            .0
            .iter()
            .map(|name| crate::pulls::reviewer_name(name).to_owned())
            .collect();
        let mut retrying_reviews: Option<RequestedReview> = None;
        // The last head a maintenance round here pushed, and what that round was: the wait
        // for its checks names it.
        let mut pushed_round: Option<(String, String)> = None;
        // The head GitHub reports and when this step first saw it: GitHub calls a head clean
        // before its CI starts when nothing requires checks, so it waits for them a while.
        let mut head_seen: Option<(String, tokio::time::Instant)> = None;
        // What CI says of the tests the last review round left failing (#4940), with its logs.
        let mut left_ci = Box::<ReviewCi>::default();
        let progress = |note: &str| self.pull_progress(id, task_id, opened, note);
        // Everything it says so answers the ask it took up last (#4022).
        let notice = |note: &str| {
            asks.answer();
            self.pull_notice(id, task_id, opened, note);
        };
        let mut statuses = PullStatuses {
            pulls,
            share: &share.name,
            report: &progress,
            leftovers,
            warned: false,
            last: None,
        };
        let report_retry =
            |wait: &RetryWait, last_wait: &mut String, poll_after: &mut Duration, state| {
                let mut note = wait.message();
                if let Some(kept) = asks.waits_for_sign_in(wait.sign_in()) {
                    note = format!("{note}; {kept}");
                }
                if *last_wait != note {
                    let mut progress = pull_request_wait(opened, &note, Waiting::Retry);
                    progress.retry_state = Some(state);
                    self.send_progress(id, task_id, progress);
                    *last_wait = note;
                }
                *poll_after = (*poll_after).min(wait.remaining());
            };
        // One it takes over is looked at at once (#1670): a round the peer it moved from
        // couldn't start, or stopped as it moved, goes on here now, not a poll later.
        // Meanwhile its repository's GitHub events about it wake it at once (#2522): by its
        // number, its branch or its head. Each wake reads its state, checks and threads; so
        // does each connect or drop of the repository's subscription, which wakes every step.
        let repo_events = pulls.events(&share.name);
        // A requester that holds the repository's forward sends the events itself (#2803): this
        // agent starts none for it, as GitHub lets a repository have only one. It sends them only
        // to an agent whose hello says it takes them, as this one's does while it has a hub.
        let relayed = self.github_events.is_some()
            && (self.peers.lock().unwrap().get(id)).is_some_and(|peer| peer.relays_events);
        let hold = |hub: &crate::github_events::Hub, repo: &str| {
            if relayed {
                hub.hold_relayed(repo)
            } else {
                hub.hold(repo)
            }
        };
        let events = repo_events.as_ref().map(|(hub, repo)| {
            let events = hold(hub, repo).subscribe(
                crate::pulls::STEP_EVENTS,
                crate::github_events::Subject::PullRequest(opened.number),
            );
            events.set_head(Some(&head));
            events.set_branch(Some(&ask.branch));
            events
        });
        // A change to its repository's rulesets, branch protection or merge queue wakes it to
        // read its base branch's merge rules again at once, not kept (#2496), and so does each
        // connect or drop of the subscription.
        let rule_events = repo_events.map(|(hub, repo)| {
            hold(&hub, &repo).subscribe(
                crate::pulls::merge_rules::RULE_EVENTS,
                crate::github_events::Subject::Repository,
            )
        });
        if relayed {
            let targets = events.iter().chain(&rule_events);
            asks.relay.to(targets.map(|sub| sub.relayed()).collect());
        }
        let mut rules_changed = false;
        let mut rules_stale = false;
        // Its first look comes a poll after it subscribed, whether or not the subscription is
        // up: what happened before it subscribed woke nothing.
        let mut poll_after = if ask.takeover.is_some() {
            Duration::ZERO
        } else {
            pulls.poll()
        };
        // A lessons repair round its owner asked for with Address now is also their ask for
        // another round (#3188), as Retry is: it starts again a CI fix that gave up on its head.
        let mut retry_requested = ask.lessons.as_ref().is_some_and(|lessons| lessons.asked);
        let mut ci_retry = CiRetry::default();
        let mut run_ci_requested = false;
        // Its owner asked it to address its review comments (#1388), until a review poll
        // takes the ask; and whether its card last offered that. A lessons repair round its
        // owner asked for with Address now asks so from the start (#3188).
        let mut address_requested = retry_requested.then(Vec::new);
        // A cancelled wait has no patch. Restore the action, not the previous worker's
        // offer number, file permissions or round budget.
        let mut carried_update = false;
        if let Some((request, at)) = carried {
            match request {
                RoundRequest::AddressReviews => address_requested = Some(Vec::new()),
                RoundRequest::RetryReviews => {
                    retrying_reviews = Some(RequestedReview {
                        head: at,
                        comments: Vec::new(),
                        allow: Vec::new(),
                        started: false,
                        asked: true,
                    });
                }
                RoundRequest::RetryCi => ci_retry.asked = Some(at),
                RoundRequest::RetryUpdate => {
                    if at == head {
                        carried_update = true;
                        asks.update.store(true, Ordering::SeqCst);
                    } else {
                        notice("Try another round couldn't be carried over: the head changed");
                    }
                }
                RoundRequest::GrantedReviews => {
                    notice("Address review comments couldn't be carried over with file grants");
                }
            }
        }
        let mut address_sent = false;
        let mut needs_sent = None;
        // A lessons repair the boss sends with the refusal of its last round's change (#3032)
        // addresses its review threads again, as Address review comments does: a refused
        // round's comment from before #3188 marks the threads it tried, though it answered none.
        let mut lessons_retry = ask
            .lessons
            .as_ref()
            .is_some_and(|lessons| lessons.last_refusal.is_some());
        // In a repository without CI (#1153): whether it has a CI workflow, as GitHub last
        // said for a head, and what the folder's checks found on a head merged with its base
        // (their signed record, or why they didn't pass), when its owner lets the boss merge
        // on them.
        let mut has_ci: Option<(String, bool)> = None;
        let mut no_ci: Option<(String, std::result::Result<Evidence, String>)> = None;
        // The empty commits it pushed to start CI that didn't start on a head again (#1367).
        let mut ci_restarts = CiRestarts::default();
        // Its requester pauses it (#1035): no round and no merge until it resumes. A round in
        // progress stops, and its card says which (#1309).
        let mut paused = self
            .served
            .lock()
            .unwrap()
            .paused_pulls
            .entry((*id, task_id))
            .or_insert_with(|| watch::Sender::new(false))
            .subscribe();
        let mut dropped: Option<String> = None;
        // The heads a lessons repair had (#2816): the boss's, and those it pushed since.
        let mut lessons_heads: HashSet<String> = HashSet::new();
        // Between its looks it doesn't hold this agent busy: an upgrade installs, and this
        // agent restarts, meanwhile, and its requester sends it to the new release (#2782).
        let work = self
            .served
            .lock()
            .unwrap()
            .running
            .get(&(*id, task_id))
            .map(|task| task.work.clone())
            .unwrap_or_default();
        loop {
            // A lessons repair's round that was refused stops the step (#2816).
            if let Some(why) = asks.lessons_stopped.lock().unwrap().clone() {
                bail!("{}{why}", crate::pulls::LESSONS_BLOCKED);
            }
            // An ask it still has to act on isn't answered yet, as when GitHub can't be read:
            // if the step ends first, the boss says it wasn't confirmed.
            if !retry_requested
                && !run_ci_requested
                && ci_retry.asked.is_none()
                && !retrying_reviews
                    .as_ref()
                    .is_some_and(RequestedReview::unanswered)
            {
                asks.answer();
            }
            // A round that waits to try again with checked work an earlier try kept still
            // holds it: only this step has that work (#1588).
            let keeps = round_watch
                .as_ref()
                .is_some_and(|rounds| rounds.try_lock().is_ok_and(|r| r.holds_kept_work()));
            if !keeps {
                work.set_aside();
            }
            self.approval_not_alone(id, task_id, &asks);
            tokio::select! {
                () = tokio::time::sleep(poll_after) => {},
                () = retry_signal.notified() => {},
                () = asks.wake.notified() => {},
                () = events_woken(events.as_ref()) => {},
                () = events_woken(rule_events.as_ref()) => rules_changed = true,
                () = asks.relay.lapsed() => {},
                Ok(()) = paused.changed() => {},
            }
            // A sign-in works again (#4476): the rounds that wait for it go on in this look.
            if let Some(failed) = asks.take_signed_in() {
                for retry in tried.values_mut() {
                    retry.signed_in(&failed);
                }
                if let Some(rounds) = &round_watch {
                    rounds.lock().await.signed_in(&failed);
                }
            }
            let action = asks.action.lock().unwrap().take();
            if let Some((action, number)) = action {
                // A delayed ask mustn't take a newer offer, even on the same head.
                // Repeated delivery of the same ask only needs another acknowledgement.
                last_wait.clear();
                let repeated = number.is_some_and(|n| asks.taken.swap(n, Ordering::SeqCst) == n);
                if number.is_some_and(|n| n != offer) && !repeated {
                    notice(match action {
                        Ask::Retry => "Retry didn't run: the step now offers a different action",
                        Ask::RunCi => "Run CI again didn't run: the step's offer changed",
                    });
                } else if !repeated {
                    match action {
                        Ask::Retry => retry_requested = true,
                        Ask::RunCi => run_ci_requested = true,
                    }
                }
            }
            self.upgrades.take_up(&work).await;
            let requested = asks.address_reviews.lock().unwrap().take();
            if let Some(allow) = requested {
                if allow.is_empty() || self.owns_peer(id) {
                    address_requested = Some(allow);
                } else {
                    progress(
                        "Address review comments refused: only the folder owner's own agent \
                         may grant files to a review round",
                    );
                    last_wait.clear();
                }
            }
            poll_after = look_after(pulls, events.as_ref(), &asks.relay, opened);
            if let Some(text) = pulls.rate_notice() {
                let _ = self.events.send(Event::GithubRateLow { text });
            }
            let now = match pulls.status(&share.name, opened.number).await {
                Ok(now) => now,
                Err(error) => {
                    let note = crate::redact::redact(&format!(
                        "waiting for GitHub to report the pull request's state: {error:#}"
                    ))
                    .0;
                    report(&mut last_wait, &note, Waiting::Github);
                    continue;
                }
            };
            if matches!(now.state.as_str(), "MERGED" | "CLOSED") {
                if retry_requested || ci_retry.asked.is_some() {
                    notice("Retry didn't run: the pull request is no longer open");
                }
                if run_ci_requested {
                    notice("Run CI again didn't run: the pull request is no longer open");
                }
                // It can merge before the step saw its failed jobs pass when they ran again.
                if now.state == "MERGED"
                    && let Some(mut rounds) = round_watch.as_ref().and_then(|w| w.try_lock().ok())
                    && let Err(error) = self
                        .settle_unrelated(pulls, id, task_id, share, opened, &head, &mut rounds)
                        .await
                {
                    progress(
                        &crate::redact::redact(&format!(
                            "couldn't read what came of the re-run of its failed jobs: {error:#}"
                        ))
                        .0,
                    );
                }
                let checked = no_ci
                    .and_then(|(at, checked)| checked.ok().filter(|_| at == head))
                    .filter(|_| now.state == "MERGED");
                return Ok(FollowEnd::Closed(
                    now.state,
                    checked.map(Box::new),
                    description.note,
                ));
            }
            // Its base branch's rules changed: the kept ones go stale now, and are read again
            // the next time it looks at them.
            if let Some(base) = now.base.as_deref()
                && std::mem::take(&mut rules_changed)
            {
                pulls.forget_merge_rules(&share.name, base);
                rules_stale = true;
            }
            // Each progress it reports from now on says how CI stands on the head (#1399).
            *asks.ci.lock().unwrap() = Some(now.ci());
            // A round, a pause or a new head needs more than an approval (#4783).
            *asks.approval.lock().unwrap() = ApprovalReport {
                approved: now.approved,
                ..ApprovalReport::default()
            };
            if *paused.borrow_and_update() {
                let paused = Actions {
                    state: Some(PullRetryState::Paused),
                    ..Actions::default()
                };
                if retry_requested || ci_retry.asked.is_some() {
                    retry_requested = false;
                    ci_retry.asked = None;
                    notice(&paused.reason(Ask::Retry));
                    last_wait.clear();
                }
                if std::mem::take(&mut run_ci_requested) {
                    notice(&paused.reason(Ask::RunCi));
                    last_wait.clear();
                }
                let note = paused_note(dropped.as_deref());
                if last_wait != note || last_actions != paused {
                    let mut progress = pull_request_wait(opened, &note, Waiting::Person);
                    progress.retry_state = paused.state;
                    self.send_progress(id, task_id, progress);
                    last_wait = note;
                    last_actions = paused;
                }
                continue;
            }
            dropped = None;
            if let Some(item) = &ask.work_item
                && (now.work_item_linking_unapproved
                    || link_checked.elapsed() >= pulls.work_item_check())
            {
                let again = unlinked.is_none();
                let linked = self
                    .link_work_item(pulls, id, task_id, share, opened, item, again)
                    .await;
                link_checked = tokio::time::Instant::now();
                // Its card said it linked it: it says again what the step waits for, or that the
                // pull request is ready, as the boss merges only one its card says is ready.
                if linked == Ok(true) {
                    last_wait.clear();
                }
                unlinked = linked.err();
            }
            let Some(tip) = now.head.as_ref().filter(|tip| tip.branch == ask.branch) else {
                report(
                    &mut last_wait,
                    "waiting for GitHub to report this pull request's head",
                    Waiting::Github,
                );
                continue;
            };
            description
                .look(pulls, &share.name, opened.number, &now, &tip.commit)
                .await;
            if run_ci_requested && !offered_head.is_empty() && offered_head != tip.commit {
                run_ci_requested = false;
                notice("Run CI again didn't run: the pull request's head changed");
                last_wait.clear();
            }
            if ask.lessons.is_some() {
                lessons_heads.insert(head.clone());
            }
            if head_seen
                .as_ref()
                .is_none_or(|(seen, _)| *seen != tip.commit)
            {
                head_seen = Some((tip.commit.clone(), tokio::time::Instant::now()));
                comparing = StalledCi::default();
                if let Some(events) = &events {
                    events.set_head(Some(&tip.commit));
                }
                // Relay the new head at once (#2803), never with the previous head's
                // failure, ready state or actions, including on reconnect.
                *asks.head.lock().unwrap() = Some(tip.commit.as_str().into());
                asks.sign_in_over();
                asks.request_over(|_| true);
                last_wait.clear();
                self.pull_wait(
                    id,
                    task_id,
                    opened,
                    "checking the pull request head",
                    Waiting::Github,
                );
            }
            let watch =
                round_watch.get_or_insert_with(|| MaintenanceRounds::watch(&share.path, &tip.id));
            let Ok(mut rounds) = watch.try_lock() else {
                continue;
            };

            // Only maintain the signed work or a verified descendant. GitHub and
            // origin can disagree briefly while a push is being reported.
            if tip.commit != head && rounds.kept_push(&tip.commit) {
                // A review round pushed it before its try stopped (#1588): it is this step's.
                head.clone_from(&tip.commit);
                approvals_watch.pushed(&head);
                pushed_round = Some((head.clone(), "Address review comments".into()));
            } else if tip.commit != head && ask.lessons.is_some() {
                // A lessons repair maintains only the head the boss verified and its own
                // pushes (#2816): a person's edit goes back to the boss, which checks it again.
                if lessons_heads.contains(&tip.commit) {
                    report(
                        &mut last_wait,
                        "waiting for GitHub to report the head this step pushed",
                        Waiting::Github,
                    );
                    continue;
                }
                bail!(
                    "{}someone else pushed `{}` to it: the boss checks it again",
                    crate::pulls::LESSONS_BLOCKED,
                    tip.commit.chars().take(12).collect::<String>()
                );
            } else if tip.commit != head {
                match self
                    .inspect_pull_head(pulls, id, share, tip, &ask.commit)
                    .await
                {
                    Ok(Some(author)) => {
                        head.clone_from(&tip.commit);
                        unasked_push = false;
                        // An ask no round took up yet still stands on the new head.
                        retrying_reviews = retrying_reviews.filter(|request| !request.started);
                        let short: String = head.chars().take(7).collect();
                        let note = format!("adopted head {short} pushed by {author}");
                        self.pull_wait(
                            id,
                            task_id,
                            opened,
                            &crate::redact::redact(&note).0,
                            Waiting::Github,
                        );
                        last_wait.clear();
                    }
                    Ok(None) => {
                        report(
                            &mut last_wait,
                            "the branch no longer contains the signed work; waiting for a person",
                            Waiting::Person,
                        );
                        continue;
                    }
                    Err(error) => {
                        let note = crate::redact::redact(&format!(
                            "waiting to verify the pull request's head: {error:#}"
                        ))
                        .0;
                        report(&mut last_wait, &note, Waiting::Github);
                        continue;
                    }
                }
            }

            // Whether its merge would make a repository skill too large (#5014), said before
            // anyone merges it.
            if let (Some(base), Some(base_commit)) = (&now.base, &now.base_commit) {
                let ends = crate::pulls::skill_sizes::Ends {
                    branch: &tip.branch,
                    head: &tip.commit,
                    base,
                    base_commit,
                };
                Box::pin(skill_sizes.look(pulls, &share.name, &share.path, &ends)).await;
            } else {
                skill_sizes.base_unread(&tip.commit, now.base.as_deref());
            }
            *asks.skill_sizes.lock().unwrap() = skill_sizes.note.as_deref().map(Into::into);

            // Read the submitted review first, then its threads. A review without any
            // comments also counts as finished; a review of the old head doesn't.
            let mut copilot_wait = None;
            if copilot_head != tip.commit || copilot.is_none() {
                // Another attempt watching this PR may have pushed and asked on this head.
                match pulls
                    .copilot_review(&share.name, opened.number, None, false)
                    .await
                {
                    Ok((review, _)) => {
                        copilot = Some(review);
                        copilot_head.clone_from(&tip.commit);
                    }
                    Err(error) => {
                        copilot_wait = Some(
                            crate::redact::redact(&format!(
                                "the status of the Copilot review request ({error:#})"
                            ))
                            .0,
                        );
                        copilot = None;
                    }
                }
            }
            if let Some(review) = &copilot
                && review.pending_at(&tip.commit)
                && copilot_done.as_ref() != Some(&tip.commit)
            {
                match pulls.copilot_reviewed(&share.name, &tip.id, review).await {
                    Ok(true) => {
                        copilot_done = Some(tip.commit.clone());
                    }
                    Ok(false) => copilot_wait = Some("Copilot's review".to_owned()),
                    Err(error) => {
                        copilot_wait = Some(
                            crate::redact::redact(&format!(
                                "GitHub to report Copilot's review ({error:#})"
                            ))
                            .0,
                        );
                    }
                }
            }
            let mut snapshot = match pulls
                .review_threads(&share.name, &tip.id, !rounds.loaded)
                .await
            {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    let note =
                        crate::redact::redact(&format!("couldn't read review comments: {error:#}"))
                            .0;
                    if review_note != note {
                        last_wait.clear();
                    }
                    report(&mut review_note, &note, Waiting::Github);
                    None
                }
            };
            let mut asked = Vec::new();
            if let Some(snapshot) = &mut snapshot {
                snapshot.note_peer_reviews(&asks.peer_reviews());
                rounds.sync(snapshot);
                asks.restore_grants(|| rounds.grants(&opened.url, &workers));
                if ask.lessons.is_some() {
                    *asks.lessons_read.lock().unwrap() = rounds.refused().map(str::to_owned);
                }
                // Rounds act only on comments from those the requester and the folder's owner
                // chose; a person acts on the rest (#1213).
                if !ask.comments_off {
                    match rounds.reopen_disputes(snapshot, pulls, &share.name).await {
                        Ok(false) => {}
                        Ok(true) => {
                            poll_after = Duration::ZERO;
                            continue;
                        }
                        Err(error) => {
                            let note = crate::redact::redact(&format!(
                                "{error:#}; the step tries again on its next pass"
                            ))
                            .0;
                            report(&mut last_wait, &note, Waiting::Github);
                            continue;
                        }
                    }
                    asked = plan_reviewers
                        .iter()
                        .map(String::as_str)
                        .chain(reviewing.iter().copied())
                        .chain(approvals_watch.asked_people())
                        .map(str::to_owned)
                        .collect();
                    snapshot.hold_others(&self.review_from(id, &share.name, ask, &asked));
                }
                snapshot.hold_checking(&asks.fix_checkers(), &head);
            }
            rounds.see_head(&head);
            let ci_waited = head_seen
                .as_ref()
                .is_some_and(|(_, seen)| seen.elapsed() > pulls.ci_start_wait());
            // A green head may have results only of other checks than the one that failed.
            let green = now.ci_started && !now.checks_pending_or_failed;
            if green
                && let Some(left) = rounds.left_failing(&head).cloned()
                && on_heap(|| {
                    self.review_failures_fixed(
                        pulls,
                        id,
                        share,
                        opened.number,
                        &head,
                        &now,
                        (ask.labels.as_slice(), closes),
                        Vec::new(),
                        (&left, ci_waited),
                        &mut left_ci,
                    )
                })
                .await
            {
                rounds.ci_had_its_turn();
            }
            // What came of the head's unrelated failures that ran again (#4664), before a fix of
            // them or a merge.
            match self
                .settle_unrelated(pulls, id, task_id, share, opened, &head, &mut rounds)
                .await
            {
                Ok(true) => last_wait.clear(),
                Ok(false) => {}
                Err(error) => {
                    let note = crate::redact::redact(&format!(
                        "waiting for GitHub: couldn't read what came of the re-run of its failed \
                         jobs: {error:#}"
                    ))
                    .0;
                    if Stop::of(&error).is_some() {
                        report(&mut last_wait, &note, Waiting::Github);
                        continue;
                    }
                    if ci_note != note {
                        last_wait.clear();
                    }
                    report(&mut ci_note, &note, Waiting::Github);
                }
            }
            // A review round asks again whenever it reads the threads: the owner may have
            // changed the folder's setting since.
            let acts_on = || self.review_from(id, &share.name, ask, &asked);
            if unasked_push && rounds.loaded {
                unasked_push = false;
                if !rounds.reviews_exhausted() {
                    copilot = self
                        .pull_copilot(pulls, id, task_id, share, opened, Some(&head), boss_copilot)
                        .await;
                    copilot_head.clone_from(&head);
                    last_wait.clear();
                    continue;
                }
            }
            let mut pushed = None;
            let mut waiting: Vec<(String, Waiting)> = Vec::new();
            let mut can_retry = false;
            // Whether a retry acts on something other than the review threads, and the waits
            // that only say those threads are open.
            let mut other_retry = false;
            let mut thread_waits: Vec<String> = Vec::new();
            // Whether the review poll is what offers another round (#3188): its open threads
            // the rounds act on were each tried, and a round asked for tries them again.
            let mut review_retry = false;
            // Whether that round only pushes the commit an earlier one couldn't push (#4604).
            let mut review_push = false;
            ci_retry.keep(&mut retry_requested);
            // Whether a round ran in this look: what it read before is old by its end.
            let mut round_ran = false;
            // The boss's merge queue asks for the base merged in, though nothing conflicts.
            let requested =
                (!ask.update_off && now.conflict.is_none() && asks.update.load(Ordering::SeqCst))
                    .then(|| {
                        now.base.as_ref().map(|base| Conflict {
                            id: tip.id.clone(),
                            base: base.clone(),
                            base_commit: String::new(),
                            branch: tip.branch.clone(),
                            head_commit: tip.commit.clone(),
                        })
                    })
                    .flatten();
            let conflict = now
                .conflict
                .as_ref()
                .filter(|conflict| conflict.head_commit == head)
                .or(requested.as_ref());
            // The head GitHub says conflicts can't merge: a round's merge replaces it, and CI
            // runs again there. Its runs would only hold runners until then (#1145).
            let conflicting = now
                .conflict
                .as_ref()
                .filter(|conflict| conflict.head_commit == head);
            if run_ci_requested && (now.ci_started || conflicting.is_some()) {
                run_ci_requested = false;
                let actions = rounds.actions(&head, &now, ask.ci_off, false);
                notice(&actions.reason(Ask::RunCi));
                last_wait.clear();
            }
            if let Some(conflicting) = conflicting
                && !ask.ci_cancel_off
                && cancelled_heads.insert(head.clone())
            {
                let short: String = head.chars().take(7).collect();
                match pulls.cancel_ci(&share.name, opened.number, &head).await {
                    Ok(0) => {}
                    Ok(_) => {
                        let note = format!(
                            "CI on `{short}` cancelled: the pull request conflicts with {}",
                            conflicting.base
                        );
                        progress(&note);
                        statuses.set(&head, CommitStatus::Pending, &note).await;
                        last_wait.clear();
                    }
                    Err(error) => progress(
                        &crate::redact::redact(&format!(
                            "couldn't cancel CI on `{short}`, which conflicts with {}: {error:#}",
                            conflicting.base
                        ))
                        .0,
                    ),
                }
            }
            if !ask.update_off
                && let Some(conflict) = conflict
            {
                // GitHub's baseRefOid need not follow the base branch's head.
                match self
                    .fetch_pull_branch(pulls, id, share, &conflict.base)
                    .await
                {
                    Ok(base) => {
                        let retry = tried
                            .entry((head.clone(), base.commit.clone()))
                            .or_default();
                        // One asked for whose try a failed sign-in stopped is still asked for.
                        let waits = *asks.pending_round.lock().unwrap();
                        let mut update_asked = std::mem::take(&mut carried_update)
                            || waits == Some(RoundRequest::RetryUpdate);
                        if (retry_requested && retry.already_tried())
                            || (requested.is_some() && retry.done)
                        {
                            update_asked = std::mem::take(&mut retry_requested);
                            *retry = RetryRound::default();
                        }
                        if let Some(wait) = retry.waiting() {
                            let state = PullRetryState::Scheduled;
                            report_retry(wait, &mut last_wait, &mut poll_after, state);
                            continue;
                        }
                        if !retry.done {
                            last_wait.clear();
                            let what = format!("Merge {} into {}", conflict.base, conflict.branch);
                            let round = on_heap(|| {
                                self.update_pull_branch(
                                    pulls,
                                    id,
                                    task_id,
                                    share,
                                    opened,
                                    conflict,
                                    requested.is_some(),
                                    update_asked,
                                    base,
                                    &ask.commit,
                                    signed,
                                    retry,
                                    boss,
                                    merger,
                                    &mut statuses,
                                )
                            });
                            let round = async {
                                if update_asked {
                                    asks.answer();
                                }
                                round.await
                            };
                            let round = match unless_paused(&mut paused, round).await {
                                Ok(round) => round,
                                Err(began) => {
                                    asks.pending_round.lock().unwrap().take();
                                    if !began && update_asked {
                                        notice(
                                            "Retry didn't start its update yet: the step is \
                                             paused, and starts it once it is resumed",
                                        );
                                        last_wait.clear();
                                    }
                                    if began {
                                        // Resumed, it merges the base in again in a new round.
                                        *retry = RetryRound::default();
                                        let kind = if requested.is_some() {
                                            "update"
                                        } else {
                                            "conflict update"
                                        };
                                        let stopped = format!("{kind} with {}", conflict.base);
                                        report(
                                            &mut last_wait,
                                            &paused_note(Some(&stopped)),
                                            Waiting::Person,
                                        );
                                        dropped = Some(stopped);
                                    }
                                    continue;
                                }
                            };
                            pushed = round;
                            round_ran = true;
                            if let Some(commit) = &pushed {
                                pushed_round = Some((commit.clone(), what));
                            }
                            if !retry.done {
                                let wait = retry.scheduled();
                                if update_asked && wait.sign_in().is_some() {
                                    asks.request_waits(RoundRequest::RetryUpdate);
                                }
                                report_retry(
                                    wait,
                                    &mut last_wait,
                                    &mut poll_after,
                                    PullRetryState::Scheduled,
                                );
                                continue;
                            }
                        }
                        if requested.is_some() {
                            asks.update.store(false, Ordering::SeqCst);
                        }
                        can_retry = retry.needs_person;
                        other_retry = can_retry;
                        // A round that pushed nothing took its time: the pull request may have
                        // merged or moved meanwhile. It reads it again at once, and never
                        // reports it ready, or waiting for a person, from what it read before
                        // (#2805). Its try is done: the next look doesn't run it again.
                        if round_ran && pushed.is_none() {
                            last_wait.clear();
                            poll_after = Duration::ZERO;
                            continue;
                        }
                    }
                    Err(error) => waiting.push((
                        crate::redact::redact(&format!(
                            "the base branch `{}` to be fetched ({error:#})",
                            conflict.base
                        ))
                        .0,
                        Waiting::Github,
                    )),
                }
            }
            let reads_ci = !ask.ci_off && conflicting.is_none() && ask.lessons.is_none();
            // The tests the last review round left failing get their CI fix before another
            // round (#4940), unless a person asks for one or CI doesn't start.
            let ci_slow = !now.ci_started && ci_waited;
            let review_asked = address_requested.is_some()
                || retrying_reviews.is_some()
                || retry_requested
                || rounds.unpushed_review().is_some()
                || rounds.kept_threads(&head).is_some();
            let mut ci_first = None;
            if pushed.is_none()
                && reads_ci
                && !ci_slow
                && !review_asked
                && !rounds.reviews_exhausted()
                && let Some(left) = rounds.ci_goes_first(&head).cloned()
                && let Some(snapshot) = &snapshot
                && snapshot.candidates.iter().any(|t| !rounds.tried(t))
            {
                let reruns = rounds.ci_reruns_on(&head);
                let labels = (ask.labels.as_slice(), closes);
                // A green head's checks were read above.
                let fixed = !green
                    && on_heap(|| {
                        self.review_failures_fixed(
                            pulls,
                            id,
                            share,
                            opened.number,
                            &head,
                            &now,
                            labels,
                            reruns,
                            (&left, ci_waited),
                            &mut left_ci,
                        )
                    })
                    .await;
                if fixed {
                    rounds.ci_had_its_turn();
                } else {
                    let tests = &left.tests;
                    let (fix, fail) = if tests.len() == 1 {
                        ("a CI fix of it", "fails")
                    } else {
                        ("a CI fix of them", "fail")
                    };
                    let note = format!(
                        "CI on {}, which still {fail} after the last review round: {fix} comes \
                         before another review round",
                        conflicts_named(tests)
                    );
                    ci_first = Some((crate::redact::redact(&note).0, Waiting::Github));
                }
            }
            let holds_reviews = ci_first.is_some();
            waiting.extend(ci_first);
            if pushed.is_none()
                && !ask.comments_off
                && !holds_reviews
                && let Some(snapshot) = &snapshot
            {
                if std::mem::take(&mut lessons_retry) && !snapshot.candidates.is_empty() {
                    address_requested.get_or_insert_default();
                }
                let before = review_note.clone();
                let waits_before = waiting.len();
                let round_asked = retrying_reviews
                    .as_ref()
                    .is_some_and(RequestedReview::unanswered);
                let polled = self.poll_pull_reviews(
                    pulls,
                    id,
                    task_id,
                    share,
                    opened,
                    tip,
                    now.base.as_deref(),
                    &ask.commit,
                    signed,
                    &mut rounds,
                    &mut review_note,
                    snapshot,
                    &acts_on,
                    &mut statuses,
                    &mut waiting,
                    &mut retry_requested,
                    &mut retrying_reviews,
                    &mut address_requested,
                    merger,
                    reads_ci.then_some((ask.labels.as_slice(), closes)),
                );
                let polled = match unless_paused(&mut paused, polled).await {
                    Ok(polled) => polled,
                    Err(began) => {
                        if began {
                            // Resumed, it addresses the comments in a new round, which says so.
                            rounds.forget_restarts();
                            let waited = asks.pending_round.lock().unwrap().take().is_some();
                            if let Some(request) = &mut retrying_reviews {
                                if waited {
                                    // Its round never got a slot: the request still stands, and
                                    // goes with the step if it moves (#3962).
                                    request.started = false;
                                } else {
                                    request.allow.clear();
                                }
                            }
                            review_note.clear();
                            let stopped = "review round".to_owned();
                            report(
                                &mut last_wait,
                                &paused_note(Some(&stopped)),
                                Waiting::Person,
                            );
                            dropped = Some(stopped);
                        }
                        continue;
                    }
                };
                if polled.is_ok() {
                    asks.request_over(|request| {
                        !matches!(request, RoundRequest::RetryCi | RoundRequest::RetryUpdate)
                    });
                }
                match polled {
                    Ok(ReviewPoll::NoChange) => {}
                    Ok(ReviewPoll::NeedsPerson) => {
                        review_retry = true;
                        if let Some(kept) = rounds.unpushed_review() {
                            review_push = true;
                            let wait =
                                kept.push_wait("the last review round", ask.lessons.is_none());
                            waiting.push((crate::redact::redact(&wait).0, Waiting::Person));
                        }
                    }
                    Ok(ReviewPoll::Pushed(commit)) => {
                        pushed_round = Some((commit.clone(), "Address review comments".into()));
                        pushed = Some(commit);
                    }
                    Ok(ReviewPoll::RefreshHead) => continue,
                    Ok(ReviewPoll::RefreshThreads) => {
                        // The comment event may already have arrived while the model ran.
                        poll_after = Duration::ZERO;
                        last_wait.clear();
                        continue;
                    }
                    Ok(ReviewPoll::Restart) => {
                        review_note.clear();
                        poll_after = Duration::ZERO;
                        continue;
                    }
                    Err(wait) => {
                        let state = PullRetryState::Scheduled;
                        report_retry(&wait, &mut last_wait, &mut poll_after, state);
                        continue;
                    }
                }
                thread_waits.extend(waiting[waits_before..].iter().map(|(why, _)| why.clone()));
                if before != review_note || (round_asked && retrying_reviews.is_none()) {
                    last_wait.clear();
                }
            }
            if ask.comments_off && address_requested.take().is_some() {
                progress(
                    "Address review comments did nothing: this step leaves review comments to \
                     people (`comments=off`)",
                );
                last_wait.clear();
            }
            rounds.drop_unpushed_ci(&head, now.base.as_deref());
            rounds.drop_gone_ci(&share.path, &head).await;
            let ci_stalled = rounds.ci_needs_person(&head);
            let reserved = ci_retry.asked.is_some();
            let same_head = ci_retry.take(&head);
            // A CI fix's push would move the head from under a review round's commit whose push
            // failed (#4604): that commit goes first, unless no try pushes it again.
            let review_unpushed = !ask.comments_off
                && rounds
                    .unpushed_review()
                    .is_some_and(|kept| kept.head == head && !kept.refused());
            // A lessons repair has its own Address now action and round limit.
            let ci_asked = ci_stalled
                && !review_unpushed
                && ((same_head && rounds.can_ask_ci(&head))
                    || (retry_requested && ask.lessons.is_some()));
            let ci_resends = rounds.resends_ci(&head, ci_asked);
            if reserved {
                if !same_head || pushed.is_some() {
                    notice("Retry didn't start a CI fix: the pull request's head changed");
                } else if review_unpushed {
                    notice(
                        "Retry didn't start a CI fix: the last review round's commit has to be \
                         pushed first",
                    );
                } else if !ci_asked
                    || conflicting.is_some()
                    || !(now.checks_pending_or_failed || ci_resends)
                {
                    let actions = rounds.actions(&head, &now, ask.ci_off, false);
                    notice(&actions.reason(Ask::Retry));
                }
                last_wait.clear();
            }
            let main_wait = rounds
                .ci_retries
                .get(&head)
                .filter(|retry| !retry.done && retry.main.waiting());
            let lessons = ask.lessons.is_some();
            let fix_wait = |rounds: &MaintenanceRounds, names: &[String], stop: Option<&str>| {
                // A lessons repair names its own action, and Retry pushes a review round's
                // commit first.
                let no_button = lessons || review_push;
                if let Some(kept) = rounds.unpushed_ci(&head) {
                    let fix = format!("the CI fix of {}", conflicts_named(names));
                    let wait = kept.push_wait(&fix, !no_button && rounds.can_ask_ci(&head));
                    return format!("{wait} ({})", rounds.budgets());
                }
                // A head whose Retry is used up needs a push: only a stop that a Retry can
                // follow offers one.
                if let Some(note) = stop.filter(|_| !no_button && rounds.can_ask_ci(&head)) {
                    rounds.ci_comment_wait(&head, note)
                } else {
                    self.ci_person_wait(rounds, &head, names, share, signed, no_button)
                }
            };
            let mut ci_fix_wait = None;
            // While the head conflicts, resolving that comes first: CI runs again on the result.
            if pushed.is_none()
                && !ask.ci_off
                && conflicting.is_none()
                && (now.checks_pending_or_failed || main_wait.is_some() || ci_resends)
                && (ci_stalled || (rounds.can_fix_ci(&head) && !review_unpushed))
            {
                // A job the step re-ran runs again until GitHub reports its
                // re-run: the wait for checks names it, and a round fixes the other failed
                // checks.
                let rerun_pending = |check: &FailedCheck| {
                    rounds
                        .ci_rerun(&head, &check.name)
                        .is_some_and(|rerun| check.rerun_pending(rerun))
                };
                let failed = pulls
                    .failed_checks(&share.name, opened.number, &head, &ask.labels)
                    .await;
                match failed {
                    // The head moved during the read: the next look answers the Retry.
                    Ok(None) => {
                        if ci_asked {
                            ci_retry.asked = Some(head.clone());
                        }
                        continue;
                    }
                    Ok(Some(failed))
                        if main_wait.is_none()
                            && !ci_resends
                            && failed.iter().all(rerun_pending) =>
                    {
                        if ci_asked {
                            notice("Retry didn't start a CI fix: no failed check needs a fix now");
                        }
                        ci_note.clear();
                    }
                    // A particular failed check can need a person even while other checks run.
                    // Known flakes still get their one re-run, which takes no round (#3617).
                    Ok(Some(failed)) if ci_stalled && !ci_asked => {
                        let names: Vec<String> =
                            failed.iter().map(|check| check.name.clone()).collect();
                        let queued: Vec<_> = failed
                            .into_iter()
                            .filter(|check| !rerun_pending(check))
                            .collect();
                        // The card says why new comments left nothing to push. A later failed
                        // job or attempt on this head gets its own verdict as usual.
                        let comment_stop = rounds
                            .ci_retries
                            .get(&head)
                            .filter(|retry| {
                                crate::pulls::ci::same_attempts(&retry.compared, &queued)
                            })
                            .and_then(RetryRound::ci_stop_note)
                            .map(str::to_owned);
                        let reran = queued
                            .iter()
                            .any(|check| rounds.ci_rerun(&head, &check.name).is_some());
                        let flakes = rounds.flakes.entry(head.clone()).or_default();
                        let mut rerun = FlakeRerun::No;
                        if !flakes.judged(&queued) {
                            let work = async {
                                let (repo, creds) = self.ci_repository(pulls, id, share).await?;
                                flakes
                                    .rerun_unasked(&repo, &creds, closes, &head, &queued, reran)
                                    .await
                            };
                            let looked = unless_paused(&mut paused, work).await;
                            if let Some(version) = flakes.ci_rustc.as_deref() {
                                self.report_ci_rustc(id, task_id, &asks, version);
                            }
                            match looked {
                                Ok(Ok(found)) => {
                                    ci_note.clear();
                                    rerun = found;
                                }
                                Ok(Err(error)) => {
                                    if Stop::of(&error).is_none() {
                                        flakes.judge(&queued);
                                    }
                                    let note = crate::redact::redact(&format!(
                                        "couldn't check {} for known flaky tests: {error:#}",
                                        conflicts_named(&names)
                                    ))
                                    .0;
                                    if ci_note != note {
                                        last_wait.clear();
                                    }
                                    report(&mut ci_note, &note, Waiting::Github);
                                }
                                Err(began) => {
                                    if began {
                                        report(&mut last_wait, &paused_note(None), Waiting::Person);
                                    }
                                    continue;
                                }
                            }
                        }
                        // A later failed job or a new attempt can change the verdict on
                        // the same head. Don't use an earlier comparison for those logs.
                        if matches!(rerun, FlakeRerun::No)
                            && rounds.unpushed_ci(&head).is_none()
                            && queued.iter().all(FailedCheck::on_actions)
                            && !rounds.ci_compared(&head, &queued)
                        {
                            let compare = self.compare_stalled_ci(
                                pulls,
                                id,
                                share,
                                tip,
                                now.base.as_deref(),
                                closes,
                                &queued,
                                &mut comparing,
                                rounds.ci_retries.entry(head.clone()),
                                &progress,
                            );
                            match unless_paused(&mut paused, compare).await {
                                Ok(Ok(Some(note))) => {
                                    report(&mut last_wait, &note, Waiting::Github);
                                    continue;
                                }
                                Ok(Ok(None)) => {}
                                Ok(Err(error)) if Stop::of(&error).is_some() => {
                                    let note = crate::redact::redact(&format!(
                                        "waiting for GitHub: couldn't compare failed checks \
                                         with main: {error:#}"
                                    ))
                                    .0;
                                    report(&mut last_wait, &note, Waiting::Github);
                                    continue;
                                }
                                // Waiting doesn't mend it, so these attempts need a person.
                                Ok(Err(error)) => {
                                    comparing = StalledCi::default();
                                    let retry = rounds.ci_retries.entry(head.clone()).or_default();
                                    retry.end_main_wait(false);
                                    retry.compared = queued;
                                    let note = crate::redact::redact(&format!(
                                        "couldn't compare failed checks with main: {error:#}"
                                    ))
                                    .0;
                                    if ci_note != note {
                                        last_wait.clear();
                                    }
                                    report(&mut ci_note, &note, Waiting::Github);
                                }
                                Err(began) => {
                                    if began {
                                        report(&mut last_wait, &paused_note(None), Waiting::Person);
                                    }
                                    continue;
                                }
                            }
                        }
                        ci_fix_wait = Some(match rerun {
                            FlakeRerun::No => {
                                let why = fix_wait(&rounds, &names, comment_stop.as_deref());
                                (why, Waiting::Person)
                            }
                            FlakeRerun::Person(why)
                                if !review_push && rounds.ci_names_retry(&head, lessons) =>
                            {
                                let fix = fix_wait(&rounds, &names, None);
                                (format!("{why}; or {fix}"), Waiting::Person)
                            }
                            FlakeRerun::Person(why) => (why, Waiting::Person),
                            // Whether it needs a person shows once the run completes (#4364).
                            FlakeRerun::ForLog(what) => (what, Waiting::Github),
                            FlakeRerun::Waiting(note) => {
                                report(&mut last_wait, &note, Waiting::Github);
                                continue;
                            }
                            FlakeRerun::Reran(jobs) => {
                                asks.acted.store(true, Ordering::SeqCst);
                                let note = self.ci_reran(
                                    pulls,
                                    id,
                                    task_id,
                                    share,
                                    opened,
                                    tip,
                                    jobs,
                                    &mut rounds,
                                    &mut statuses,
                                );
                                pushed_round = Some((head.clone(), note.await));
                                last_wait.clear();
                                continue;
                            }
                        });
                    }
                    Ok(Some(failed)) => {
                        if retry_requested && !ci_asked && ask.lessons.is_none() {
                            let actions = rounds.actions(&head, &now, ask.ci_off, true);
                            notice(&actions.reason(Ask::Retry));
                        }
                        // The checks its round is queued for, the one to look at first first.
                        let mut queued: Vec<_> = failed
                            .into_iter()
                            .filter(|check| !rerun_pending(check))
                            .collect();
                        // While the jobs run again there may be no failed checks at all.
                        // The wait is for main, not for another result on the old merge.
                        if queued.is_empty()
                            && let Some(retry) = main_wait
                        {
                            queued.extend_from_slice(retry.main.waiting_checks());
                        }
                        // Nor does pushing a checked fix again wait for them to fail: it names
                        // the checks its round fixed.
                        if queued.is_empty()
                            && let Some(retry) = rounds.ci_retries.get(&head)
                        {
                            queued.extend_from_slice(&retry.compared);
                        }
                        let names: Vec<String> =
                            queued.iter().map(|check| check.name.clone()).collect();
                        if ci_stalled {
                            rounds.ask_ci(&head);
                        }
                        // Include a requested fix in the displayed count before it starts.
                        let mut round = rounds.ci_round(&head);
                        let mut has_round = rounds.has_ci_round(&head);
                        let fixes_left = rounds.ci_fixes_left(&head);
                        let reruns = rounds.ci_reruns_on(&head);
                        let free_push_used = rounds.ci_free_push_used;
                        let lost_push = rounds.lost_ci_push(&head);
                        let refusal = rounds.refused_ci().cloned();
                        let rounds = &mut *rounds;
                        let flakes = rounds.flakes.entry(head.clone()).or_default();
                        if ci_stalled {
                            flakes.asked();
                        }
                        let still_waits =
                            flakes.waits_for(&queued) || flakes.unrelated.waits_for(&queued);
                        let retry = rounds.ci_retries.entry(head.clone()).or_default();
                        retry_requested = false;
                        if let Some(wait) = retry.waiting() {
                            let state = PullRetryState::Automatic;
                            report_retry(wait, &mut last_wait, &mut poll_after, state);
                            continue;
                        }
                        retry.ci_free_push_used = free_push_used;
                        retry.lost_push = lost_push;
                        retry.refusal = refusal;
                        has_round |= retry.requested || retry.ci_repeat > 0;
                        if !has_round {
                            // Only its wait for main's fix brought it here.
                            round =
                                format!("update with {}", now.base.as_deref().unwrap_or("main"));
                        }
                        let fixed = on_heap(|| {
                            self.fix_pull_ci(
                                pulls,
                                id,
                                task_id,
                                share,
                                opened,
                                tip,
                                now.base.as_deref(),
                                closes,
                                &ask.commit,
                                signed,
                                &queued,
                                &ask.labels,
                                &reruns,
                                &round,
                                has_round,
                                fixes_left,
                                merger,
                                retry,
                                flakes,
                                &mut statuses,
                            )
                        });
                        let fixed = async {
                            if ci_asked {
                                asks.answer();
                            }
                            fixed.await
                        };
                        asks.fixing_ci.store(true, Ordering::SeqCst);
                        let fixed = unless_paused(&mut paused, fixed).await;
                        asks.fixing_ci.store(false, Ordering::SeqCst);
                        let fixed = match fixed {
                            Ok(fixed) => fixed,
                            Err(began) => {
                                asks.pending_round.lock().unwrap().take();
                                if !began && ci_asked {
                                    notice(
                                        "Retry didn't start its CI fix yet: the step is paused, \
                                         and starts it once it is resumed",
                                    );
                                    last_wait.clear();
                                }
                                if began {
                                    // Resumed, it fixes the checks in a new round.
                                    let stopped = format!("CI fix of {}", conflicts_named(&names));
                                    report(
                                        &mut last_wait,
                                        &paused_note(Some(&stopped)),
                                        Waiting::Person,
                                    );
                                    dropped = Some(stopped);
                                }
                                continue;
                            }
                        };
                        let fixing = match fixed {
                            CiRound::NextFix => {
                                rounds.next_ci_fix(&head);
                                last_wait.clear();
                                // No GitHub event wakes the step for it.
                                poll_after = Duration::ZERO;
                                continue;
                            }
                            CiRound::Fixed(pushed_now, fixing) => {
                                pushed = pushed_now;
                                Some(fixing)
                            }
                            CiRound::Reran(jobs) => {
                                asks.acted.store(true, Ordering::SeqCst);
                                let note = self.ci_reran(
                                    pulls,
                                    id,
                                    task_id,
                                    share,
                                    opened,
                                    tip,
                                    jobs,
                                    rounds,
                                    &mut statuses,
                                );
                                pushed_round = Some((head.clone(), note.await));
                                last_wait.clear();
                                continue;
                            }
                            // No round ran. The next look reads its run again.
                            CiRound::Person(why) => {
                                if !still_waits {
                                    last_wait.clear();
                                }
                                ci_fix_wait = Some((why, Waiting::Person));
                                None
                            }
                            // CI changed while it waited for its slot (#2086): it ran nothing and
                            // used none of the rounds, and the step waits for the checks. One a
                            // person's Retry started stays asked for on its head: it runs once a
                            // check fails there again, still the head's one (#1680).
                            CiRound::Dropped => {
                                last_wait.clear();
                                continue;
                            }
                        };
                        if let Some(fixing) = fixing {
                            if let Some(commit) = &pushed {
                                let what = if retry.main.waiting() {
                                    "Updated the branch with main's fix".to_owned()
                                } else {
                                    ci_push_note(&conflicts_named(&fixing), retry)
                                };
                                pushed_round = Some((commit.clone(), what));
                            }
                            if !retry.done {
                                let wait = retry.scheduled();
                                if retry.requested && wait.sign_in().is_some() {
                                    asks.request_waits(RoundRequest::RetryCi);
                                }
                                report_retry(
                                    wait,
                                    &mut last_wait,
                                    &mut poll_after,
                                    PullRetryState::Automatic,
                                );
                                continue;
                            }
                            let needs_person = retry.needs_person;
                            let changed = retry.ci_comments_changed();
                            let stopped = retry.ci_stopped(fixes_left);
                            if !changed || retry.compared.is_empty() {
                                retry.compared = queued;
                            }
                            let updates_main = retry.main.waiting();
                            let unpushed =
                                retry.unpushed().and_then(|(kept, _)| kept.tip().cloned());
                            rounds.note_ci_push(&head, unpushed);
                            if pushed.is_some() {
                                rounds.ci_pushed();
                            }
                            if changed || !updates_main {
                                rounds.end_ci(&head, stopped);
                                rounds.ci_had_its_turn();
                            }
                            rounds.ci_free_push_used |=
                                changed && pushed.is_some() && !updates_main;
                            if needs_person {
                                let stop = rounds
                                    .ci_retries
                                    .get(&head)
                                    .and_then(RetryRound::ci_stop_note);
                                ci_fix_wait =
                                    Some((fix_wait(rounds, &fixing, stop), Waiting::Person));
                            }
                            last_wait.clear();
                        } else {
                            rounds.ci_had_its_turn();
                        }
                    }
                    Err(error) => {
                        if ci_asked {
                            ci_retry.asked = Some(head.clone());
                        }
                        let note = crate::redact::redact(&format!(
                            "couldn't read the pull request's required checks: {error:#}"
                        ))
                        .0;
                        if ci_note != note {
                            last_wait.clear();
                        }
                        report(&mut ci_note, &note, Waiting::Github);
                        if main_wait.is_some() {
                            // A green re-run on the old merge isn't readiness to merge.
                            continue;
                        }
                    }
                }
            }
            // Checks that pass meanwhile don't publish a CI fix whose push failed (#4604): the head
            // still waits for a person to ask for that push. No try pushes a refused commit.
            if ci_fix_wait.is_none()
                && pushed.is_none()
                && conflicting.is_none()
                && !ask.ci_off
                && let Some(retry) = rounds.ci_retries.get(&head)
                && retry.unpushed().is_some_and(|(kept, _)| !kept.refused())
            {
                let names: Vec<String> = retry
                    .compared
                    .iter()
                    .map(|check| check.name.clone())
                    .collect();
                ci_fix_wait = Some((fix_wait(&rounds, &names, None), Waiting::Person));
            }
            // After a failed update with main's fix, a green re-run of the old merge leaves no
            // failed check to ask a person about, but the head still isn't ready.
            if ci_fix_wait.is_none()
                && pushed.is_none()
                && conflicting.is_none()
                && !ask.ci_off
                && rounds
                    .ci_retries
                    .get(&head)
                    .is_some_and(|retry| retry.lacks_main)
            {
                let short: String = head.chars().take(7).collect();
                waiting.push((
                    format!(
                        "a person to merge {} into the branch: `{short}` lacks main's fix, the \
                         step couldn't update it, and a re-run can't pick it up",
                        now.base.as_deref().unwrap_or("main")
                    ),
                    Waiting::Person,
                ));
            }
            // Each wait for a sign-in ended this look above: no round waits for one now.
            asks.sign_in_over();
            asks.request_over(|_| true);
            let ci_waits = ci_fix_wait.is_some();
            let ci_person = matches!(&ci_fix_wait, Some((_, Waiting::Person)));
            let ci_names_retry = ci_person && !review_push && rounds.ci_names_retry(&head, lessons);
            can_retry |=
                review_push || (review_retry && (lessons || (!ci_waits && rounds.exhausted())));
            if ci_person {
                can_retry |= ci_names_retry || lessons;
                other_retry |= ci_names_retry;
            }
            waiting.extend(ci_fix_wait);
            // A person's ask for another round no round above took.
            let retry_asked = retry_requested;
            retry_requested = false;
            if let Some(commit) = pushed {
                if retry_asked {
                    notice("Retry didn't start another round: the step pushed a new head");
                }
                if std::mem::take(&mut run_ci_requested) {
                    notice("Run CI again didn't run: the step pushed a new head");
                }
                rounds.pushed_before_restart(&tip.commit, &commit);
                head = commit;
                approvals_watch.pushed(&head);
                if rounds.loaded {
                    if !rounds.reviews_exhausted() {
                        copilot = self
                            .pull_copilot(
                                pulls,
                                id,
                                task_id,
                                share,
                                opened,
                                Some(&head),
                                boss_copilot,
                            )
                            .await;
                        copilot_head.clone_from(&head);
                    }
                } else {
                    unasked_push = true;
                }
                last_wait.clear();
                retrying_reviews = retrying_reviews.filter(|request| !request.started);
                continue; // Never report readiness from the snapshot before a push.
            }

            // CI that didn't start on the head (#1367): GitHub reports no CI check on it, and
            // its check suites say a workflow's run failed to start, or none appeared. It isn't
            // a CI failure: no CI fix round runs for it.
            let run_ci = std::mem::take(&mut run_ci_requested);
            let mut ci_wait: Option<(String, Waiting)> = None;
            if !now.ci_started && conflicting.is_none() {
                let waited = head_seen
                    .as_ref()
                    .map_or(Duration::ZERO, |(_, seen)| seen.elapsed());
                let wait = pulls.ci_start_wait();
                match pulls
                    .ci_not_started(&share.name, opened.number, &tip.commit, waited, wait)
                    .await
                {
                    Ok(Some(found)) => {
                        let started = self.start_ci_again(
                            pulls,
                            id,
                            task_id,
                            share,
                            opened,
                            ask,
                            tip,
                            &found,
                            run_ci,
                            &mut ci_restarts,
                        );
                        match started.await {
                            CiStart::Pushed(commit) => {
                                asks.acted.store(true, Ordering::SeqCst);
                                pushed_round =
                                    Some((commit.clone(), CI_RESTART_SUBJECT.to_owned()));
                                approvals_watch.pushed(&commit);
                                rounds.pushed_before_restart(&tip.commit, &commit);
                                head = commit;
                                last_wait.clear();
                                continue;
                            }
                            CiStart::Queued => {
                                asks.acted.store(true, Ordering::SeqCst);
                                // The head stays: what it queued gets the whole wait to start,
                                // as an empty commit's CI does.
                                head_seen = Some((tip.commit.clone(), tokio::time::Instant::now()));
                                last_wait.clear();
                                continue;
                            }
                            CiStart::Waiting(note, kind) => ci_wait = Some((note, kind)),
                        }
                    }
                    Ok(None) => {}
                    Err(error) => waiting.push((
                        crate::redact::redact(&format!(
                            "GitHub to report the head's check suites ({error:#})"
                        ))
                        .0,
                        Waiting::Github,
                    )),
                }
            }
            if run_ci {
                if let Some((note, _)) = &ci_wait {
                    notice(&format!("Run CI again couldn't start CI: {note}"));
                } else {
                    let actions = rounds.actions(&head, &now, ask.ci_off, false);
                    notice(&actions.reason(Ask::RunCi));
                }
                last_wait.clear();
            }

            if let Some(base) = now.base.as_deref()
                && (!rules_read
                    || rules_stale
                    || matches!(
                        now.merge_state.as_deref(),
                        Some(
                            "BLOCKED"
                                | crate::azure_repos::POLICIES_PENDING
                                | crate::azure_repos::POLICY_REJECTED
                        )
                    ))
            {
                rules_stale = false;
                match pulls.merge_rules(&share.name, base).await {
                    Ok(read) => {
                        rules_read = true;
                        let unreadable = read
                            .as_ref()
                            .map(crate::pulls::merge_rules::MergeRules::unreadable)
                            .unwrap_or_default();
                        if !unreadable.is_empty() && unreadable != rules_unreadable {
                            eprintln!(
                                "{}",
                                crate::redact::redact(&format!(
                                    "pull request #{}: couldn't read the base branch's merge \
                                     rules: {}",
                                    opened.number,
                                    unreadable.join("; ")
                                ))
                                .0
                            );
                        }
                        rules_unreadable = unreadable;
                        base_rules = read;
                    }
                    // The last reading stays until GitHub answers again.
                    Err(error) => eprintln!(
                        "{}",
                        crate::redact::redact(&format!(
                            "pull request #{}: couldn't read the base branch's merge rules: \
                             {error:#}",
                            opened.number
                        ))
                        .0
                    ),
                }
            }
            // The unmet rules the step names (#2496), for its card.
            let mut rule_items: Vec<crate::protocol::MergeRule> = Vec::new();
            // How the boss merges it under the rules, when the boss merges it.
            let method: Option<Box<str>> = merger
                .and(base_rules.as_ref())
                .map(|rules| rules.method_words().into());
            // Whether it names the pull request's open review threads, which stand for Azure
            // DevOps' comment requirements policy.
            let mut threads_named = false;
            let conversations = base_rules
                .as_ref()
                .filter(|rules| rules.conversations())
                .zip(snapshot.as_ref());
            if let Some((rules, reviews)) = conversations {
                // The base branch requires every conversation resolved, whoever started it.
                let unmet = rules.conversations_unmet(&reviews.open);
                threads_named = !unmet.is_empty();
                waiting.extend(
                    unmet
                        .iter()
                        .map(|rule| (rule.text.clone(), Waiting::Person)),
                );
                rule_items.extend(unmet);
            } else {
                match snapshot.as_ref().map(|snapshot| snapshot.unresolved) {
                    Some(0) => (),
                    Some(n) => {
                        threads_named = true;
                        let why = match n {
                            1 => "1 unresolved review thread".to_owned(),
                            n => format!("{n} unresolved review threads"),
                        };
                        thread_waits.push(why.clone());
                        waiting.push((why, Waiting::Person));
                    }
                    None => waiting.push((
                        "GitHub to confirm which review threads are unresolved".to_owned(),
                        Waiting::Github,
                    )),
                }
            }
            // The threads whose reviewer checks the fix itself (#4770).
            let mut fix_checks: Vec<FixCheck> = Vec::new();
            for (peer, _) in snapshot.iter().flat_map(|reviews| &reviews.checking) {
                if fix_checks.iter().any(|check| check.peer == *peer) {
                    continue;
                }
                let short: String = head.chars().take(7).collect();
                waiting.push((
                    format!("{peer} to check the fix on `{short}`"),
                    Waiting::Github,
                ));
                fix_checks.push(FixCheck {
                    peer: peer.clone(),
                    head: head.clone(),
                });
            }
            if let Some(why) = copilot_wait {
                waiting.push((why, Waiting::Github));
            }
            if (can_retry || review_retry) && waiting.is_empty() {
                waiting.push((
                    "a person after the last maintenance round".to_owned(),
                    Waiting::Person,
                ));
            }
            // A reading that fails keeps the last one until GitHub answers again.
            approvals = approvals_watch
                .poll(
                    pulls,
                    &share.name,
                    opened.number,
                    now.base.as_deref(),
                    &tip.commit,
                    &plan_reviewers,
                )
                .await
                .or(approvals.take());
            // Why it asked again after its own push, said once on the pull request (#1208).
            if let Some(notice) = approvals_watch.take_notice()
                && let Err(error) = pulls.comment(&share.name, &tip.id, &notice).await
            {
                eprintln!(
                    "{}",
                    crate::redact::redact(&format!(
                        "couldn't say on pull request #{} why it asked for a review again: \
                         {error:#}",
                        opened.number
                    ))
                    .0
                );
            }
            // A draft is marked ready for review before its approvals: reviewers come then.
            let promote = ask.draft && now.can_mark_ready() && waiting.is_empty();
            if let Some(approvals) = &approvals {
                let missing = approvals.missing();
                waiting.extend(missing.into_iter().map(|why| (why, Waiting::Person)));
            }
            let mut merge_wait = now.merge_wait();
            // Blocked only by the merge queue the base branch's rules require (#2496).
            let mut queue_only = false;
            // GitHub says only that the merge is blocked: the base branch's rules say by what
            // (#2496), and the wait names them instead.
            if merge_wait.as_deref() == Some(crate::pulls::BLOCKED_WAIT)
                && let Some(rules) = &base_rules
            {
                let checks = rules.checks_unmet(now.head_checks.as_deref());
                waiting.extend(
                    checks
                        .iter()
                        .map(|rule| (rule.text.clone(), Waiting::Github)),
                );
                rule_items.extend(checks);
                let approvals_named = approvals
                    .as_ref()
                    .is_some_and(|approvals| !approvals.missing().is_empty());
                // A merge queue blocks a direct merge: the boss adds the pull request to the
                // queue, which merges it, so nothing else blocked it.
                let queues = rules.rules.merge_queue;
                // The threads their reviewers check, which the wait names, block it.
                let checking = !fix_checks.is_empty() && rules.conversations();
                if checking {
                    merge_wait = None;
                } else if rule_items.is_empty() && !approvals_named && queues {
                    merge_wait = None;
                    queue_only = true;
                } else if rule_items.is_empty() && !approvals_named {
                    let others = rules.others();
                    waiting.extend(
                        others
                            .iter()
                            .map(|rule| (rule.text.clone(), Waiting::Person)),
                    );
                    rule_items.extend(others);
                }
                if !rule_items.is_empty() || approvals_named {
                    merge_wait = None;
                }
            }
            // Azure DevOps says only that a blocking branch policy holds the merge: the wait
            // names what each still needs instead (#2496), the review threads named above
            // standing for its comment requirements.
            if matches!(
                merge_wait.as_deref(),
                Some(crate::pulls::POLICIES_PENDING_WAIT | crate::pulls::POLICY_REJECTED_WAIT)
            ) && !now.policies_unmet.is_empty()
            {
                for unmet in &now.policies_unmet {
                    if unmet.comments && threads_named {
                        continue;
                    }
                    let kind = if unmet.person {
                        Waiting::Person
                    } else {
                        Waiting::Github
                    };
                    waiting.push((unmet.rule.text.clone(), kind));
                    rule_items.push(unmet.rule.clone());
                }
                merge_wait = None;
            }
            // A cancelled check run that no other run of its job replaced: the step re-runs its
            // job once, and again on a person's Retry, and what it says of the check is what
            // the merge waits for (#1717).
            let mut cancelled = None;
            if let Some(check) = now.cancelled_wait() {
                let found = self
                    .rerun_cancelled(
                        pulls,
                        id,
                        task_id,
                        share,
                        opened,
                        tip,
                        check,
                        &mut rounds,
                        retry_asked,
                    )
                    .await;
                if found.reran {
                    asks.acted.store(true, Ordering::SeqCst);
                    pushed_round = Some((tip.commit.clone(), format!("re-ran `{}`", check.name)));
                }
                cancelled = Some(found);
            }
            // No CI started on the head: in a repository without a CI workflow, as GitHub says
            // (#1153), the folder's owner may let the boss merge on the folder's checks, which
            // this agent runs on the head merged with its base.
            let no_checks = merge_wait.as_deref() == Some(crate::pulls::CHECKS_TO_START);
            let start_wait = pulls.checks_start_wait();
            let stalling = no_checks
                && head_seen
                    .as_ref()
                    .is_some_and(|(_, seen)| seen.elapsed() >= start_wait);
            let allowed = self
                .shares
                .lock()
                .unwrap()
                .get(&share.name)
                .is_some_and(|current| current.merge_without_ci);
            let opted = no_checks && waiting.is_empty() && merger.is_some() && allowed;
            if (opted || stalling) && has_ci.as_ref().is_none_or(|(at, _)| *at != tip.commit) {
                match pulls.has_workflows(&share.name).await {
                    Ok(has) => has_ci = Some((tip.commit.clone(), has)),
                    Err(error) if opted => waiting.push((
                        crate::redact::redact(&format!(
                            "GitHub to list the repository's workflows ({error:#})"
                        ))
                        .0,
                        Waiting::Github,
                    )),
                    Err(_) => {}
                }
            }
            let without_workflows = has_ci
                .as_ref()
                .is_some_and(|(at, has)| *at == tip.commit && !has);
            let mut without_ci = None;
            if opted && without_workflows {
                let short: String = tip.commit.chars().take(7).collect();
                let checked = no_ci.as_ref().filter(|(at, _)| *at == tip.commit);
                if checked.is_none_or(|(_, found)| retry_asked && found.is_err()) {
                    progress(&format!(
                        "this repository has no CI: running the folder's checks on `{short}` \
                         merged with its base"
                    ));
                    let found = self.check_without_ci(
                        pulls,
                        id,
                        task_id,
                        share,
                        tip,
                        now.base.as_deref(),
                        signed,
                        boss,
                        leftovers,
                    );
                    let found = match unless_paused(&mut paused, found).await {
                        Ok(found) => found,
                        Err(began) => {
                            if began {
                                // Resumed, it runs them again.
                                let stopped = format!("checks on `{short}` merged with its base");
                                report(
                                    &mut last_wait,
                                    &paused_note(Some(&stopped)),
                                    Waiting::Person,
                                );
                                dropped = Some(stopped);
                            } else {
                                // The next look says the pause is why.
                                retry_requested = retry_asked;
                            }
                            continue;
                        }
                    };
                    let found = found.map_err(|error| {
                        crate::redact::redact(&format!(
                            "a person: this repository has no CI, and the folder's checks \
                             didn't pass on `{short}` merged with its base: {error:#}"
                        ))
                        .0
                    });
                    no_ci = Some((tip.commit.clone(), found));
                    last_wait.clear();
                    continue;
                }
                match checked.map(|(_, found)| found) {
                    Some(Ok(record)) => {
                        merge_wait = None;
                        without_ci = Some(record);
                    }
                    Some(Err(why)) => {
                        merge_wait = None;
                        can_retry = true;
                        other_retry = true;
                        waiting.push((why.clone(), Waiting::Person));
                    }
                    None => {}
                }
            }
            // The step's own `proofkin` status, worked out again from its state each time the
            // poll reads the review threads (#1388): a failure a round left, such as for
            // declined threads a person has since resolved, doesn't outlast what it was for.
            if snapshot.is_some() {
                let mut needs: Vec<String> = ci_wait
                    .iter()
                    .filter(|(_, kind)| *kind == Waiting::Person)
                    .map(|(note, _)| note.clone())
                    .collect();
                // What it says of a cancelled check says what it waits for (#1717).
                needs.extend(
                    cancelled
                        .iter()
                        .filter(|found| found.waiting == Waiting::Person)
                        .map(|found| found.note.clone()),
                );
                let mut reasons: Vec<String> = Vec::new();
                if let Some(why) = merge_wait.as_deref()
                    && cancelled.is_none()
                {
                    let (said, kind) = merge_wait_on(why, &tip.commit, pushed_round.as_ref());
                    let stalled =
                        why == crate::pulls::CHECKS_TO_START && stalling && ci_wait.is_none();
                    if stalled || kind == Waiting::Person {
                        reasons.push(said);
                    }
                }
                reasons.extend(
                    waiting
                        .iter()
                        .filter(|(_, kind)| *kind == Waiting::Person)
                        .map(|(why, _)| why.clone()),
                );
                if !reasons.is_empty() {
                    needs.push(format!("waiting for {}", reasons.join("; ")));
                }
                statuses
                    .work_out(&tip.commit, now.own_status.as_deref(), &needs, retry_asked)
                    .await;
            }
            if retry_asked {
                if let Some(found) = &cancelled {
                    notice(&format!("Retry: {}", found.note));
                } else if snapshot.is_some() {
                    notice(
                        "Retry rechecked the proofkin status; no maintenance round needed a retry",
                    );
                } else {
                    notice(
                        "Retry couldn't recheck the proofkin status: review threads were unavailable",
                    );
                }
                last_wait.clear();
            }
            // Whether only someone else's approval is missing (#4783), once the peers that
            // approve for the boss had their turn on this head.
            let their_turn =
                approvals_watch.people_now(&tip.commit, crate::check_history::now_ms());
            let mut look = Look {
                now: &now,
                every_check: None,
                waiting: &waiting,
                merge_wait: merge_wait.as_deref(),
                approvals: approvals.as_ref(),
                rules: base_rules.as_ref(),
                comments_resolved: snapshot
                    .as_ref()
                    .is_some_and(|reviews| reviews.unresolved == 0 && reviews.open.is_empty()),
                ci_stopped: ci_wait.is_some()
                    || cancelled.is_some()
                    || asks.fixing_ci.load(Ordering::SeqCst),
            };
            let need = now.approval.as_deref();
            if let Some(need) = need.or_else(|| approvals_watch.need(&tip.commit))
                && their_turn
                && look.waits_for_approval_alone()
            {
                if look.needs_workflows()
                    && has_ci.as_ref().is_none_or(|(at, _)| *at != tip.commit)
                    && let Ok(has) = pulls.has_workflows(&share.name).await
                {
                    has_ci = Some((tip.commit.clone(), has));
                }
                let workflows = has_ci.as_ref().filter(|(at, _)| *at == tip.commit);
                if look.needs_every_check() {
                    let read = pulls.every_check(&share.name, opened.number, &tip.commit);
                    match read.await {
                        Ok(checks) => look.every_check = Some(checks),
                        Err(error) => {
                            *asks.approval.lock().unwrap() = ApprovalReport {
                                unread: Some(crate::pulls::approvals::said(&error)),
                                ..ApprovalReport::default()
                            };
                        }
                    }
                }
                if let Some(checks_required) = look.checks_met(workflows.map(|(_, has)| *has)) {
                    let described = now.description.as_ref().map(|d| d.text.clone());
                    let about = ApprovalNeeded {
                        number: opened.number,
                        url: opened.url.clone(),
                        head: tip.commit.clone(),
                        title: ask.title.clone(),
                        description: described.unwrap_or_default(),
                        fixes: approval_need::fixed(closes, &opened.url),
                        checks_required,
                        boss_merges: merger.is_some(),
                        ..ApprovalNeeded::default()
                    };
                    let base = now.base.as_deref().filter(|_| need.wants_owners());
                    // GitHub's blocked merge doesn't say that a deployment is missing too.
                    let environments = base_rules.as_ref().map(|r| &r.rules.deployments[..]);
                    let deployed = pulls
                        .deployment_missing(
                            &share.name,
                            &tip.commit,
                            environments.unwrap_or_default(),
                        )
                        .await;
                    let read = match deployed {
                        Ok(None) => approval_facts
                            .read(pulls, &share.name, opened.number, &tip.commit, base)
                            .await
                            .map_err(|error| crate::pulls::approvals::said(&error)),
                        Ok(Some(missing)) => Err(missing),
                        Err(error) => Err(crate::pulls::approvals::said(&error)),
                    };
                    *asks.approval.lock().unwrap() = match read {
                        Ok(facts) => ApprovalReport {
                            needed: Some(need.needed(facts, about)),
                            ..ApprovalReport::default()
                        },
                        Err(why) => ApprovalReport {
                            unread: Some(why),
                            ..ApprovalReport::default()
                        },
                    };
                }
            }
            let announce = merge_wait.is_none()
                && waiting.is_empty()
                && ci_wait.is_none()
                && !rounds.ready.contains(&tip.commit);
            // Don't act on a different head or merge state that arrived while polling reviews.
            if (promote || announce)
                && !pulls
                    .status(&share.name, opened.number)
                    .await
                    .is_ok_and(|current| {
                        current.head.as_ref() == Some(tip)
                            && if promote {
                                current.can_mark_ready()
                            } else {
                                let wait = current.merge_wait();
                                // Never ready while GitHub shows its own status failing. A
                                // merge queue alone blocking it doesn't keep it from ready.
                                (wait.is_none()
                                    || without_ci.is_some()
                                        && wait.as_deref() == Some(crate::pulls::CHECKS_TO_START)
                                    || queue_only
                                        && wait.as_deref() == Some(crate::pulls::BLOCKED_WAIT))
                                    && current.own_status_passed()
                            }
                    })
            {
                report(
                    &mut last_wait,
                    "waiting for GitHub to confirm the pull request is ready",
                    Waiting::Github,
                );
                continue;
            }
            if promote {
                let note = match pulls.mark_ready(&share.name, &tip.id).await {
                    Ok(()) => "marked the draft ready for review; waiting for GitHub to confirm it can be merged".to_owned(),
                    Err(error) => crate::redact::redact(&format!("couldn't mark the draft ready for review: {error:#}")).0,
                };
                report(&mut last_wait, &note, Waiting::Github);
                continue;
            }
            // Without checks for a while, the head needs a person: one who knows whether the
            // repository has CI. It is never reported ready meanwhile.
            let mut stalled = None;
            if let Some(why) = merge_wait.as_deref() {
                if cancelled.is_some() {
                    // What it says of the cancelled check says what it waits for (#1717).
                } else if why == crate::pulls::CHECKS_TO_START && ci_wait.is_some() {
                    // What it says of CI that didn't start says what it waits for.
                } else if ci_waits
                    && [
                        crate::pulls::CHECKS_FAILED_WAIT,
                        crate::pulls::CHECKS_TO_PASS_WAIT,
                    ]
                    .contains(&why)
                {
                    // What it says of the failed check says what it waits for, though other
                    // checks can still run (#1680).
                } else if ci_waits && !ci_person && why == crate::pulls::BLOCKED_WAIT {
                    // The failed job, whose log it waits for, says why GitHub blocks the merge
                    // (#4364). The approvals it lacks are waits of their own.
                } else if why == crate::pulls::CHECKS_TO_START && stalling {
                    let short: String = tip.commit.chars().take(7).collect();
                    let waited = crate::pulls::duration_words(start_wait);
                    let mut note = format!(
                        "no GitHub checks started on `{short}` in {waited}: merge it yourself if \
                         this repository has no CI"
                    );
                    if without_workflows {
                        let folder = &share.name;
                        note += &format!(
                            ". It has no CI workflow: add one with `proofkin repo add-ci {folder}`"
                        );
                        if !allowed {
                            note += &format!(
                                ", or let the boss merge on this agent's checks with `proofkin \
                                 share pull-requests {folder} --merge-without-ci`"
                            );
                        }
                    }
                    stalled = Some(note);
                } else {
                    let (why, kind) = merge_wait_on(why, &tip.commit, pushed_round.as_ref());
                    waiting.insert(0, (why, kind));
                }
            }
            if stalled.is_some() || ci_wait.is_some() || cancelled.is_some() || !waiting.is_empty()
            {
                // A person, if anything it waits for needs one.
                let person = stalled
                    .as_ref()
                    .or_else(|| {
                        ci_wait
                            .as_ref()
                            .filter(|(_, kind)| *kind == Waiting::Person)
                            .map(|(note, _)| note)
                    })
                    .or_else(|| {
                        cancelled
                            .as_ref()
                            .filter(|found| found.waiting == Waiting::Person)
                            .map(|found| &found.note)
                    })
                    .or_else(|| {
                        waiting
                            .iter()
                            .find(|(_, kind)| *kind == Waiting::Person)
                            .map(|(note, _)| note)
                    });
                let kind = if person.is_some() {
                    Waiting::Person
                } else {
                    Waiting::Github
                };
                let needs = person.map(|why| crate::protocol::PullNeeds::person(why));
                let run_ci = ci_wait.is_some();
                // What it says of a cancelled check names the card's button (#1717, #2979).
                let cancelled_retry = cancelled.as_ref().is_some_and(|found| found.retry);
                // What else needs a person beside the review threads. The card lists the
                // approvals and merge rules by themselves.
                let missing = approvals.as_ref().map(|a| a.missing()).unwrap_or_default();
                let blockers: Vec<&str> = waiting
                    .iter()
                    .filter(|(why, kind)| {
                        *kind == Waiting::Person
                            && !thread_waits.contains(why)
                            && !missing.contains(why)
                            && !rule_items.iter().any(|rule| rule.text == *why)
                    })
                    .map(|(why, _)| why.as_str())
                    .collect();
                let mut others = reviews::OtherWaits {
                    why: ci_wait
                        .iter()
                        .filter(|(_, kind)| *kind == Waiting::Person)
                        .map(|(note, _)| note.clone())
                        .chain(stalled.clone())
                        .chain(
                            cancelled
                                .iter()
                                .filter(|found| found.waiting == Waiting::Person)
                                .map(|found| found.note.clone()),
                        )
                        .collect(),
                    retry: other_retry || cancelled_retry,
                };
                if !blockers.is_empty() {
                    others
                        .why
                        .push(format!("waiting for {}", blockers.join("; ")));
                }
                let reasons: Vec<&str> = waiting.iter().map(|(why, _)| why.as_str()).collect();
                let mut notes: Vec<String> = ci_wait
                    .map(|(note, _)| note)
                    .into_iter()
                    .chain(stalled)
                    .chain(cancelled.map(|found| found.note))
                    .collect();
                if !reasons.is_empty() {
                    notes.push(format!("waiting for {}", reasons.join("; ")));
                }
                if rounds.loaded && !ci_waits {
                    notes.push(rounds.budgets());
                }
                // Why its Azure Boards work item isn't linked: a branch policy may need it.
                notes.extend(unlinked.clone());
                notes.extend(description.note.clone());
                notes.extend(skill_sizes.note.clone());
                let mut note = notes.join("; ");
                // Before what its owner can ask for, which a lessons repair's reason ends with.
                if kind == Waiting::Person
                    && !ask.comments_off
                    && let Some(reviews) = &snapshot
                    && reviews.unresolved != 0
                {
                    let (ignored, held) = other_threads(reviews);
                    let count = match reviews.unresolved {
                        1 => "1 review thread needs you".to_owned(),
                        n => format!("{n} review threads need you"),
                    };
                    note.push_str(&format!("; {count}{ignored}{held}"));
                }
                // What its owner can ask a lessons repair for (#3188): its row offers another
                // round only where one acts on something, and otherwise says why not. Threads a
                // round left untried only because the rounds are used up aren't tried.
                let tried = match &snapshot {
                    Some(reviews)
                        if review_retry
                            && !review_push
                            && reviews.candidates.iter().all(|thread| rounds.tried(thread)) =>
                    {
                        reviews.candidates.len() + reviews.replied.len()
                    }
                    _ => 0,
                };
                if ask.lessons.is_some() && tried > 0 {
                    let threads = if tried == 1 {
                        "its open review thread its rounds act on was".to_owned()
                    } else {
                        format!("its {tried} open review threads its rounds act on were each")
                    };
                    note.push_str(&format!(
                        "; {threads} tried by a round already: Address now… tries them again"
                    ));
                } else if can_retry
                    && !ci_names_retry
                    && !cancelled_retry
                    && (!review_push || lessons)
                {
                    // Once the rounds are used up, what it says of the failed check names the
                    // card's button (#2979).
                    note.push_str("; you can ask for another round");
                } else if ask.lessons.is_some()
                    && kind == Waiting::Person
                    && snapshot.is_some()
                    && !can_retry
                    && !ci_names_retry
                    && !cancelled_retry
                    && !run_ci
                {
                    note.push_str(&format!("; {}", crate::pulls::LESSONS_NOTHING));
                }
                // The threads no round acts on, for a person to (#1213).
                let held: Vec<crate::protocol::HeldReview> = match &snapshot {
                    Some(reviews) if kind == Waiting::Person && !ask.comments_off => {
                        reviews.held.iter().take(MAX_HELD_LISTED).cloned().collect()
                    }
                    _ => Vec::new(),
                };
                // Its handling of the review threads doesn't go on by itself: its owner may ask
                // it to address every open thread its rounds act on, declined ones included.
                let address = kind == Waiting::Person
                    && !ask.comments_off
                    && self
                        .executor
                        .as_deref()
                        .is_some_and(|e| !e.providers().is_empty())
                    && snapshot.as_ref().is_some_and(|reviews| {
                        !reviews.candidates.is_empty() || !reviews.replied.is_empty()
                    });
                let mut declines = Vec::new();
                let mut can_grant = false;
                if kind == Waiting::Person
                    && !ask.comments_off
                    && let Some(reviews) = &snapshot
                {
                    declines = reviews
                        .replied
                        .iter()
                        .filter_map(|t| t.worker_decline(&opened.url, &workers))
                        .collect();
                    can_grant = address
                        && declines.iter().any(|d| d.refusal.is_some())
                        && self.owns_peer(id)
                        && crate::pulls::retry::supports_review_permissions(Some(
                            &self.upgrades.version,
                        ))
                        && self
                            .peers
                            .lock()
                            .unwrap()
                            .get(id)
                            .is_some_and(super::PeerHandle::supports_review_permissions);
                    for refusal in declines.iter().filter_map(|d| d.refusal.as_ref()) {
                        note.push_str("; ");
                        note.push_str(&crate::signoff::policy_wait(refusal, address, can_grant));
                    }
                }
                let mut progress = Progress {
                    needs,
                    address_reviews: address,
                    declined_reviews: declines,
                    waiting: Some(kind),
                    ..pull_request_progress(opened, &note)
                };
                if let Some(reviews) = &snapshot {
                    reviews.describe_wait(
                        &mut progress,
                        &rounds,
                        ask.comments_off,
                        conversations.is_some(),
                        can_grant,
                        &others,
                    );
                }
                let mut actions = rounds.actions(&head, &now, ask.ci_off, ci_person);
                actions.retry = can_retry || cancelled_retry;
                actions.run_ci = run_ci;
                // Retry can also refresh the step's own status after a person acts (#1388).
                if kind == Waiting::Person
                    && !actions.retry
                    && !run_ci
                    && actions.state.is_none()
                    && now.ci() == crate::protocol::Ci::Passing
                    && snapshot.is_some()
                {
                    actions.state = Some(PullRetryState::RecheckStatus);
                }
                // A Retry may already be on its way. Only a new offer can change
                // what it asks for; a poll finding no failed jobs mustn't turn a
                // CI fix into a status write or a review round.
                if actions.allows(Ask::Retry) {
                    ci_retry.head = ci_names_retry.then(|| head.clone());
                }
                if last_wait != note
                    || needs_sent != progress.needs
                    || actions != last_actions
                    || approvals != approvals_sent
                    || held != held_sent
                    || address != address_sent
                    || rule_items != rules_sent
                    || method != method_sent
                    || fix_checks != fix_checks_sent
                    || *asks.approval.lock().unwrap() != *asks.approval_sent.lock().unwrap()
                {
                    needs_sent.clone_from(&progress.needs);
                    progress.retry = actions.retry;
                    progress.retry_state = actions.state;
                    progress.run_ci = run_ci;
                    if actions.allows(Ask::Retry) || run_ci {
                        if actions != last_actions
                            || offered_head != head
                            || asks.answered.load(Ordering::SeqCst) == offer
                        {
                            offer += 1;
                        }
                        progress.pull_offer = Some(offer);
                        offered_head.clone_from(&head);
                    }
                    last_actions = actions;
                    address_sent = address;
                    progress.approvals = approvals.clone().map(Box::new);
                    approvals_sent.clone_from(&approvals);
                    progress.held_reviews.clone_from(&held);
                    held_sent = held;
                    progress.merge_rules.clone_from(&rule_items);
                    rules_sent = rule_items;
                    progress.merge_method.clone_from(&method);
                    method_sent = method;
                    progress.fix_checks.clone_from(&fix_checks);
                    fix_checks_sent = fix_checks;
                    self.send_progress(id, task_id, progress);
                    last_wait = note;
                }
                // A lessons repair's round is over once it waits for a person (#2816): the boss
                // decides what is next.
                if ask.lessons.is_some() && kind == Waiting::Person {
                    if let Some(why) = asks.lessons_stopped.lock().unwrap().clone() {
                        bail!("{}{why}", crate::pulls::LESSONS_BLOCKED);
                    }
                    // A round that posted, pushed and re-ran nothing, at the head the boss
                    // verified, used up none of the repair's rounds (#3188).
                    let idle = !asks.acted.load(Ordering::SeqCst)
                        && ask
                            .lessons
                            .as_ref()
                            .is_some_and(|lessons| lessons.head == tip.commit);
                    return Ok(FollowEnd::Repaired(crate::pulls::lessons_waits(
                        &tip.commit,
                        &last_wait,
                        idle,
                    )));
                }
                continue;
            }
            if announce {
                let result = async {
                    let body = reviews::ready_comment(&tip.commit, merger)?;
                    pulls.comment(&share.name, &tip.id, &body).await
                }
                .await;
                match result {
                    Ok(()) => {
                        asks.acted.store(true, Ordering::SeqCst);
                        rounds.ready.insert(tip.commit.clone());
                    }
                    Err(error) => {
                        // GitHub may have posted it even if we didn't get its reply.
                        rounds.loaded = false;
                        let note = crate::redact::redact(&format!(
                            "ready to merge; couldn't comment on GitHub: {error:#}"
                        ))
                        .0;
                        report(&mut last_wait, &note, Waiting::Merge);
                        continue;
                    }
                }
            }
            // Who merges it: the boss on its own, or the owner reading this in its web UI.
            let note = match (merger, without_ci) {
                (Some(boss), Some(record)) => format!(
                    "ready to merge: this repository has no CI, so {boss} merges it on {}",
                    crate::pulls::checks_without_ci(record, "this agent")
                ),
                _ => merger.map_or_else(
                    || "ready for you to merge".to_owned(),
                    |boss| format!("ready to merge: {boss} merges it once it's green"),
                ),
            };
            // Why its Azure Boards work item isn't linked, though no branch policy needs it.
            let note = [&unlinked, &description.note, &skill_sizes.note]
                .into_iter()
                .flatten()
                .fold(note, |note, why| format!("{note}; {why}"));
            let note = if rounds.loaded {
                format!("{note}; {}", rounds.budgets())
            } else {
                note
            };
            let ready = crate::protocol::ReadyPullRequest {
                url: opened.url.clone(),
                number: opened.number,
                head: tip.commit.clone(),
                base: now.base.clone().unwrap_or_default(),
                base_commit: now.base_commit.clone().unwrap_or_default(),
                without_ci: without_ci.cloned().map(Box::new),
            };
            if last_wait != note
                || ready_sent.as_ref() != Some(&ready)
                || approvals != approvals_sent
                || method != method_sent
            {
                ready_sent = Some(ready.clone());
                approvals_sent.clone_from(&approvals);
                method_sent.clone_from(&method);
                self.send_progress(
                    id,
                    task_id,
                    Progress {
                        ready_pull_request: Some(ready),
                        approvals: approvals.clone().map(Box::new),
                        merge_method: method,
                        ..pull_request_wait(opened, &note, Waiting::Merge)
                    },
                );
                last_wait = note;
            }
            // Repaired: the boss merges it as its repository's merge setting says (#2816).
            if ask.lessons.is_some() {
                if let Some(why) = asks.lessons_stopped.lock().unwrap().clone() {
                    bail!("{}{why}", crate::pulls::LESSONS_BLOCKED);
                }
                // A round that posted, pushed and re-ran nothing, at the head the boss verified,
                // used up none of the repair's rounds, though it ends ready (#3188).
                let idle = !asks.acted.load(Ordering::SeqCst)
                    && ask
                        .lessons
                        .as_ref()
                        .is_some_and(|lessons| lessons.head == tip.commit);
                return Ok(FollowEnd::Repaired(crate::pulls::lessons_ready(
                    &tip.commit,
                    idle,
                )));
            }
        }
    }

    /// Says that someone else's approval is no longer all that is missing (#4783), when the
    /// step's last look found so and said nothing: its requester mustn't ask for it.
    fn approval_not_alone(&self, id: &EndpointId, task_id: u64, asks: &PullAsks) {
        let said = asks.approval_sent.lock().unwrap().needed.is_some();
        if !said || asks.approval.lock().unwrap().needed.is_some() {
            return;
        }
        let last = (self.last_progress.lock().unwrap())
            .get(&(*id, task_id))
            .cloned();
        if let Some(last) = last {
            self.send_progress(id, task_id, Progress { log: None, ..last });
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn pull_copilot(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        head: Option<&str>,
        boss_asks: bool,
    ) -> Option<CopilotReview> {
        let (review, notice) = match pulls
            .copilot_review(&share.name, opened.number, head, boss_asks)
            .await
        {
            Ok((review, notice)) => (Some(review), notice),
            Err(error) => (
                None,
                Some(format!(
                    "couldn't check the Copilot review request: {error:#}"
                )),
            ),
        };
        if let Some(notice) = notice {
            let notice = crate::redact::redact(&notice).0;
            self.pull_wait(id, task_id, opened, &notice, Waiting::Github);
        }
        review
    }

    /// Links pull request `opened` to its run's Azure Boards work item `item` (#1891) unless
    /// it is linked already, saying so on the step's card when it links it (`again`: it was
    /// linked, and the link went missing): whether it linked it now, or why it couldn't, for the
    /// card to say while the step waits.
    #[allow(clippy::too_many_arguments)]
    async fn link_work_item(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        item: &NamedWorkItem,
        again: bool,
    ) -> std::result::Result<bool, String> {
        match pulls.link_work_item(&share.name, opened.number, item).await {
            Ok(false) => Ok(false),
            Ok(true) => {
                let note = if again {
                    format!(
                        "linked it to Azure Boards work item {} again: the link was missing",
                        item.id
                    )
                } else {
                    format!("linked it to Azure Boards work item {}", item.id)
                };
                self.pull_progress(id, task_id, opened, &note);
                Ok(true)
            }
            Err(error) => Err(crate::redact::redact(&format!(
                "couldn't link it to Azure Boards work item {}: {error:#}",
                item.id
            ))
            .0),
        }
    }

    pub(super) fn pull_progress(&self, id: &EndpointId, task_id: u64, opened: &Opened, note: &str) {
        self.send_progress(id, task_id, pull_request_progress(opened, note));
    }

    /// The step waits for `waiting`, outside this agent.
    pub(super) fn pull_wait(
        &self,
        id: &EndpointId,
        task_id: u64,
        opened: &Opened,
        note: &str,
        waiting: Waiting,
    ) {
        self.send_progress(id, task_id, pull_request_wait(opened, note, waiting));
    }

    /// A maintenance round ended with `report`, as posted on the pull request. The step
    /// waits again, for `waiting`, saying `note`; the report goes with it as its last round,
    /// `round` says what kind of round it was, and `fact` is the development fact of a round
    /// that pushed a fix (#1550).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pull_round_ended(
        &self,
        id: &EndpointId,
        task_id: u64,
        opened: &Opened,
        note: &str,
        waiting: Waiting,
        report: &str,
        round: crate::retro::PullRound,
        fact: Option<crate::repo_lessons::Observed>,
    ) {
        if let Some(asks) = self.pull_asks(id, task_id) {
            asks.acted.store(true, Ordering::SeqCst);
        }
        self.send_progress(
            id,
            task_id,
            Progress {
                last_round: Some(report.to_owned()),
                pull_round: Some(round),
                // Only a timed-out CI fix that another follows ends so.
                retry_state: (waiting == Waiting::Retry).then_some(PullRetryState::Automatic),
                // A repair of the boss's lessons pull request teaches no lesson (#2816).
                lesson_fact: fact
                    .filter(|_| self.lessons_repair(id, task_id).is_none())
                    .map(Box::new),
                ..pull_request_wait(opened, note, waiting)
            },
        );
    }

    /// What the owner let the step's review rounds change beyond their pull request's files,
    /// for its signed output. A step that took the pull request over, or found it open, reads
    /// what earlier rounds recorded when it ended before its first look at the comments.
    async fn granted_rounds(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        ask: &PullRequestAsk,
    ) -> Vec<String> {
        let asks = self.pull_asks(id, task_id).unwrap_or_default();
        let earlier = ask.takeover.is_some() || opened.existed;
        if earlier && !asks.grants_restored.load(Ordering::SeqCst) {
            let read = async {
                let now = pulls.status(&share.name, opened.number).await?;
                let tip = now.head.context("GitHub didn't report its head")?;
                pulls.review_threads(&share.name, &tip.id, true).await
            };
            match read.await {
                Ok(reviews) => asks.restore_grants(|| {
                    reviews.map_or_else(Vec::new, |reviews| {
                        reviews.grants(&opened.url, &ask.workers(self.endpoint.id()))
                    })
                }),
                Err(error) => {
                    let note = format!(
                        "Couldn't read which files the owner let earlier review rounds change: \
                         {error:#}"
                    );
                    let mut grants = asks.round_grants.lock().unwrap();
                    grants.push(crate::redact::redact(&note).0);
                }
            }
        }
        let grants = asks.round_grants.lock().unwrap();
        grants.clone()
    }

    pub(super) fn measured_rustc(&self, share: &Share, signed: &Evidence) -> Option<String> {
        let tools = self.toolchains.lock().unwrap();
        if let Some(version) = tools.get(&share.name).and_then(|t| t.rustc.clone()) {
            return Some(version);
        }
        // A step can move. Its signed checks then describe a different machine.
        if signed.signer_id != self.endpoint.id().to_string() {
            return None;
        }
        signed
            .checks
            .iter()
            .find_map(|c| c.toolchain.as_ref()?.rustc.clone())
    }

    pub(super) fn ci_person_wait(
        &self,
        rounds: &MaintenanceRounds,
        head: &str,
        names: &[String],
        share: &Share,
        signed: &Evidence,
        lessons: bool,
    ) -> String {
        let wait = if lessons && !rounds.exhausted() {
            rounds.ci_fix_wait(head, names)
        } else {
            rounds.ci_person_wait(head, names)
        };
        if let Some(retry) = rounds.ci_retries.get(head)
            && !retry.rust.note.is_empty()
        {
            return format!("{wait}; {}", retry.rust.note);
        }
        // The last fix can have pushed a new head with no rounds left. Reuse the
        // logs read for its free flake re-run, without starting a tool or a round.
        if let Some(ci) = rounds.flakes.get(head).and_then(|f| f.ci_rustc.as_deref())
            && let Some(worker) = self.measured_rustc(share, signed)
            && let Some(why) = crate::pulls::ci::rust::difference(ci, &worker)
        {
            return format!("{wait}; {why}");
        }
        wait
    }

    /// The linked repository for a free flake re-run or a comparison with main.
    async fn ci_repository(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        share: &Share,
    ) -> Result<(Repo, GithubCredentials)> {
        self.pull_update_access(id, share)?;
        let (repo, creds) = pulls.merge_repository(&share.name).await?;
        if repo.path.canonicalize()? != share.path.canonicalize()? {
            bail!("the linked clone isn't the shared folder");
        }
        Ok((repo, creds))
    }

    /// Whether the checks on `head` ended and none fails one of the tests any more that the last
    /// review round `left` failing (#4940), nor did one of an earlier head that has no result on
    /// `head` yet. Once `waited`, such a check had its time to start and no longer counts.
    /// Unsure, it says no: their CI fix reads them too. `now` keeps the logs it reads.
    #[allow(clippy::too_many_arguments)]
    async fn review_failures_fixed(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        share: &Share,
        number: u64,
        head: &str,
        status: &crate::pulls::Status,
        reads: (&[String], &[String]),
        reruns: Vec<(String, CiRerun)>,
        (left, waited): (&LeftFailing, bool),
        now: &mut ReviewCi,
    ) -> bool {
        let ended = || {
            status.head_checks.as_ref().is_some_and(|checks| {
                !checks.is_empty()
                    && checks
                        .iter()
                        .all(|check| check.state != crate::pulls::merge_rules::CheckState::Pending)
            })
        };
        if !status.ci_started || status.checks_pending_or_failed && (!ended() || !reruns.is_empty())
        {
            return false;
        }
        let before = if waited {
            Vec::new()
        } else {
            left.before.clone()
        };
        let from = self
            .review_checks(pulls, id, share, status, reads, reruns, before)
            .await;
        let named = super::pull_rounds::review_failures;
        let read = now.refresh(pulls, &share.name, number, head, status, &from, named);
        read.await.is_ok() && now.all_read() && !left.tests.iter().any(|test| now.fails(test))
    }

    /// The checks a review round reads its failed tests from, and with `now`, what they say
    /// now. Its locals stay out of [`Inner::poll_pull_reviews`]' future.
    #[allow(clippy::too_many_arguments)]
    async fn read_review_ci<'a>(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        share: &Share,
        (number, head): (u64, &str),
        status: &crate::pulls::Status,
        reads: (&'a [String], &'a [String]),
        earlier: Box<ReviewEarlier>,
        now: Option<&mut ReviewCi>,
    ) -> Box<ReviewChecks<'a>> {
        let (reruns, previous) = *earlier;
        let previous = previous.into_iter().collect();
        let mut from = Box::new(
            self.review_checks(pulls, id, share, status, reads, reruns, previous)
                .await,
        );
        from.keeps_limits = true;
        let failures = super::pull_rounds::review_failures;
        if let Some(now) = now
            && let Err(error) = now
                .refresh(pulls, &share.name, number, head, status, &from, failures)
                .await
        {
            let why = format!("couldn't read the pull request's failed tests: {error:#}");
            eprintln!("{}: {}", self.name, crate::redact::redact(&why).0);
        }
        from
    }

    /// What a review round on the head `status` has reads its failed tests with (#4940).
    #[allow(clippy::too_many_arguments)]
    async fn review_checks<'a>(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        share: &Share,
        status: &crate::pulls::Status,
        (labels, closes): (&'a [String], &'a [String]),
        reruns: Vec<(String, CiRerun)>,
        previous: Vec<String>,
    ) -> ReviewChecks<'a> {
        // A host without one, such as Azure DevOps, has no comparison with main.
        let repository = self.ci_repository(pulls, id, share).await.ok();
        ReviewChecks {
            labels,
            closes,
            reruns,
            head: status.head.as_ref().map(|head| head.commit.clone()),
            previous,
            repository: repository.map(|(repo, creds)| {
                let default_base = status.base.as_deref() == Some(repo.branch.as_str());
                (repo, creds, default_base)
            }),
            keeps_limits: false,
        }
    }

    /// Start the same wait as a CI fix, but without taking a slot or asking for a round, or
    /// waiting for a log: the step's look goes on, for pushes, merges and new threads.
    #[allow(clippy::too_many_arguments)]
    async fn compare_stalled_ci(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        share: &Share,
        tip: &PullHead,
        base: Option<&str>,
        closes: &[String],
        checks: &[FailedCheck],
        stalled: &mut StalledCi,
        entry: Entry<'_, String, RetryRound>,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<Option<String>> {
        let (repo, creds) = self.ci_repository(pulls, id, share).await?;
        if base != Some(repo.branch.as_str()) {
            *stalled = StalledCi::default();
            return Ok(None);
        }
        let main = match stalled.compare(&repo, &creds, closes, checks).await? {
            StalledLook::Compared(main) => main,
            StalledLook::NotYet => return Ok(None),
            StalledLook::NoLog(name) => {
                *stalled = StalledCi::default();
                let retry = entry.or_default();
                retry.end_main_wait(false);
                retry.compared = checks.to_vec();
                let note = format!("couldn't read the log of `{name}`: GitHub didn't give it");
                progress(&crate::redact::redact(&note).0);
                return Ok(None);
            }
        };
        if !main.pending() || main.all() {
            *stalled = StalledCi::default();
        }
        let Some(mut note) = stalled_ci_wait(entry.or_default(), main, checks) else {
            return Ok(None);
        };
        if let Err(error) = retry_transient(Repeat::IfUnsent, || {
            pulls.comment(&share.name, &tip.id, &note)
        })
        .await
        {
            note += &crate::redact::redact(&format!("; couldn't comment on GitHub: {error:#}")).0;
        }
        Ok(Some(note))
    }

    /// Looks what came of the one re-run of `head`'s failures that looked unrelated to its
    /// change (#4664): whether something did. The tests that passed are flaky, which the step's
    /// card says, and the feed once.
    #[allow(clippy::too_many_arguments)]
    async fn settle_unrelated(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        head: &str,
        rounds: &mut MaintenanceRounds,
    ) -> Result<bool> {
        let Some(flakes) = rounds.flakes.get_mut(head) else {
            return Ok(false);
        };
        if !flakes.unrelated.unsettled() {
            return Ok(false);
        }
        let (repo, creds) = self.ci_repository(pulls, id, share).await?;
        match flakes.unrelated.look(&creds, &repo.slug).await? {
            Looked::Nothing => return Ok(false),
            Looked::Failed => {}
            Looked::NotStarted(jobs) => {
                for job in jobs {
                    rounds.forget_ci_rerun(head, &job);
                }
            }
            Looked::Passed { notes, new } => {
                let redact = |text: &str| crate::redact::redact(text).0;
                let all = redact(&notes.join("; "));
                let wait = format!("{all}; {}", rounds.budgets());
                let said = |notice| Progress {
                    rerun: Some(all.as_str().into()),
                    notice,
                    ..pull_request_wait(opened, &wait, Waiting::Github)
                };
                if new {
                    for note in &notes {
                        let note = format!("pull request #{}: {}", opened.number, redact(note));
                        self.send_progress(id, task_id, said(Some(note)));
                    }
                } else {
                    self.send_progress(id, task_id, said(None));
                }
            }
        }
        Ok(true)
    }

    /// GitHub re-runs failed `jobs` of `tip` instead of a CI fix: what the step says of it.
    /// Known flakes are saved on the pull request, so that after a restart a CI fix still
    /// leaves them alone.
    #[allow(clippy::too_many_arguments)]
    async fn ci_reran(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        tip: &PullHead,
        jobs: Vec<(String, CiRerun)>,
        rounds: &mut MaintenanceRounds,
        statuses: &mut PullStatuses<'_>,
    ) -> String {
        let redact = |text: &str| crate::redact::redact(text).0;
        let head = &tip.commit;
        let notes: Vec<String> = jobs.iter().map(|(name, rerun)| rerun.note(name)).collect();
        let note = redact(&notes.join("; "));
        let saved = rounds
            .flakes
            .get(head)
            .and_then(|flakes| SavedFlakes::of(head, &jobs, &flakes.known));
        let names: Vec<&str> = jobs.iter().map(|(name, _)| name.as_str()).collect();
        let status = format!("Re-ran CI: {}", names.join(", "));
        for (name, rerun) in &jobs {
            rounds.record_ci_rerun(head, name, rerun.clone());
        }
        if let Some(flakes) = rounds.flakes.get_mut(head) {
            flakes.reran(&jobs);
        }
        statuses.set(head, CommitStatus::Success, &status).await;
        if let Some(saved) = saved {
            let body = saved.comment(&note);
            let said = retry_transient(Repeat::IfUnsent, || {
                pulls.comment(&share.name, &tip.id, &body)
            })
            .await;
            if let Err(error) = said {
                let note = format!(
                    "{note}, but couldn't say so on the pull request, so after a restart a CI \
                     fix may not leave its known flakes alone: {error:#}"
                );
                self.pull_progress(id, task_id, opened, &redact(&note));
            }
        }
        let wait = format!("{note}; {}", rounds.budgets());
        self.send_progress(
            id,
            task_id,
            Progress {
                rerun: Some(note.as_str().into()),
                ..pull_request_wait(opened, &wait, Waiting::Github)
            },
        );
        note
    }

    /// The GitHub accounts whose review comments the rounds of pull request step `ask`
    /// from `requester` act on, besides Copilot's and this agent's own (#1213): the
    /// requester's, the reviewers the step asked (`asked`) and those folder `share`'s owner
    /// names (`proofkin share pull-requests --review-from`).
    fn review_from(
        &self,
        requester: &EndpointId,
        share: &str,
        ask: &PullRequestAsk,
        asked: &[String],
    ) -> Vec<String> {
        let mut logins: Vec<String> = ask.requester_github.iter().cloned().collect();
        let listed = self
            .trust
            .lock()
            .unwrap()
            .get(requester)
            .and_then(|peer| peer.github.clone());
        logins.extend(listed);
        logins.extend_from_slice(asked);
        if let Some(live) = self.shares.lock().unwrap().get(share) {
            logins.extend(live.review_from.iter().cloned());
        }
        logins
    }

    /// The GitHub logins whose review threads a lesson may come from without its owner's
    /// approval (#2462): `own`, this agent's account, and each account its trusted peers
    /// proved, while they aren't held.
    fn trusted_review_logins(&self, own: &str) -> Vec<String> {
        let trust = self.trust.lock().unwrap();
        let mut logins = vec![own.to_owned()];
        logins.extend(
            trust
                .peers
                .iter()
                .filter_map(|peer| trust.review_login(&peer.id, None))
                .map(str::to_owned),
        );
        logins
    }

    /// Runs the review round the open threads need, if any. `ci`: the step's labels and the
    /// issues its pull request closes, for a round that fixes CI's failed tests too (#4940).
    #[allow(clippy::too_many_arguments)]
    async fn poll_pull_reviews(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        tip: &PullHead,
        base: Option<&str>,
        original: &str,
        signed: &Evidence,
        rounds: &mut MaintenanceRounds,
        last_note: &mut String,
        reviews: &ReviewThreads,
        acts_on: &(dyn Fn() -> Vec<String> + Send + Sync),
        statuses: &mut PullStatuses<'_>,
        waiting: &mut Vec<(String, Waiting)>,
        retry_requested: &mut bool,
        retrying: &mut Option<RequestedReview>,
        address: &mut Option<Vec<String>>,
        merger: Option<&str>,
        ci: Option<(&[String], &[String])>,
    ) -> Result<ReviewPoll, RetryWait> {
        let (ignored, held) = other_threads(reviews);
        let previously_reported = !last_note.is_empty();
        // `waiting` is None while it works on the threads.
        let mut report = |note: &str, waiting: Option<Waiting>| {
            let note = format!("{}{ignored}{held}", crate::redact::redact(note).0);
            if *last_note != note {
                match waiting {
                    Some(waiting) => self.pull_wait(id, task_id, opened, &note, waiting),
                    None => self.pull_progress(id, task_id, opened, &note),
                }
                *last_note = note;
            }
        };
        // A person's ask to push a commit that turns out unusable gets an ordinary round.
        let had_unpushed = rounds.unpushed_review().is_some();
        rounds.drop_unpushed(&tip.commit, base, reviews);
        rounds.drop_gone(&share.path).await;
        let asked = address.is_some() || (*retry_requested && had_unpushed);
        rounds.give_up_refused(&tip.commit, reviews, asked);
        let exhausted = rounds.reviews_exhausted();
        let no_model = self
            .executor
            .as_deref()
            .is_none_or(|e| e.providers().is_empty());
        let can_retry =
            !no_model && (!reviews.candidates.is_empty() || !reviews.replied.is_empty());
        // Resume under the key of the checked work, or of the edits a stopped try left. The
        // fresh snapshot may have gained comments or lost threads since (#1588). A person's
        // new ask takes every open thread, so it only goes on with checked work.
        // Pushing a commit whose push failed takes neither a model nor used up rounds (#4604).
        let retry_acts = *retry_requested && (had_unpushed || (can_retry && rounds.exhausted()));
        let asked = address.is_some() || (retrying.is_none() && retry_acts);
        let kept = rounds.kept_threads(&tip.commit).or_else(|| {
            (!asked)
                .then(|| rounds.edited_threads(&tip.commit, reviews))
                .flatten()
        });
        let mut pending: Vec<_> = match &kept {
            Some(threads) => threads.iter().collect(),
            None => reviews.candidates.iter().chain(&reviews.replied).collect(),
        };
        // Address review comments (#1388): a round on every open thread its rounds act on,
        // the declined ones included, even after the automatic rounds stopped.
        let mut moved_on = false;
        if let Some(request) = retrying {
            let comments = reviews::review_key(&pending);
            if request.head != tip.commit || request.comments != comments {
                // The ask still stands, but files granted to a round that began don't pass to
                // one on another head or other comments.
                if std::mem::take(&mut request.started) {
                    request.allow.clear();
                }
                request.head.clone_from(&tip.commit);
                request.comments = comments;
                moved_on = true;
            }
        }
        let mut addressing = address.take();
        let manual = retrying.is_some() || addressing.is_some() || retry_acts;
        if !manual && kept.is_none() {
            pending = reviews
                .candidates
                .iter()
                .filter(|thread| !rounds.tried(thread))
                .collect();
        }
        if pending.is_empty() {
            if retrying.take().is_some_and(|request| request.unanswered()) {
                if let Some(asks) = self.pull_asks(id, task_id) {
                    asks.answer();
                }
                self.pull_notice(
                    id,
                    task_id,
                    opened,
                    "Retry didn't start a review round: no open review thread needs one now",
                );
            }
            if addressing.is_some() {
                report(
                    "Address review comments found no open review thread its rounds act on",
                    None,
                );
            } else if reviews.unresolved == 0 && (reviews.ignored > 0 || previously_reported) {
                report("waiting for it to be merged", Some(Waiting::Github));
            }
            return Ok(if can_retry {
                ReviewPoll::NeedsPerson
            } else {
                ReviewPoll::NoChange
            });
        }
        rounds.carry_edits(&tip.commit, &pending);
        // A round whose earlier try kept the model's checked work goes on without the model,
        // whatever rounds are left (#1588).
        let goes_on = rounds.review_retry(&pending).kept.is_some();
        let blocked = if goes_on {
            None
        } else if exhausted && !manual {
            Some("the pull request's review rounds are used up")
        } else if rounds.reviews_unsettled() && !manual && kept.is_none() {
            Some(rounds.unsettled_reason())
        } else if no_model {
            Some("this agent serves no model provider")
        } else {
            None
        };
        if let Some(reason) = blocked {
            let locations: Vec<_> = pending.iter().map(|thread| thread.location()).collect();
            // A thread someone commented on after a round resolved it (#3363), by its link. The
            // boss's own ask to redo a decline is no such dispute, and one the rounds' account
            // resolved says why it is open and what closes it (#3974).
            let threads: Vec<_> = pending
                .iter()
                .filter_map(|thread| thread.reopened())
                .collect();
            let named = |which: &dyn Fn(&reviews::Reopened) -> bool| {
                let named: Vec<_> = threads
                    .iter()
                    .filter(|thread| which(thread))
                    .map(reviews::Reopened::named)
                    .collect();
                (!named.is_empty()).then(|| named.join(", "))
            };
            let mut reopened = String::new();
            if let Some(named) = named(&|thread| !thread.boss_redo && !thread.own_account) {
                reopened.push_str(&format!(
                    "; a comment came on {named} after a round resolved it"
                ));
            }
            if let Some(named) = named(&|thread| thread.boss_redo) {
                reopened.push_str(&format!("; on {named}, the boss asked for it to be redone"));
            }
            if let Some(named) = named(&|thread| thread.own_account) {
                reopened.push_str(&format!("; Proofkin reopened {named}"));
            }
            let note = format!(
                "a person to address {} ({reason}{reopened})",
                conflicts_named(&locations)
            );
            waiting.push((crate::redact::redact(&note).0, Waiting::Person));
            *retrying = None;
            return Ok(if no_model {
                ReviewPoll::NoChange
            } else {
                ReviewPoll::NeedsPerson
            });
        }
        // Named before its retry record is borrowed from the rounds.
        let mut round = rounds.review_round();
        let nth = rounds.next_review();
        let earlier = Box::new((
            rounds.ci_reruns_on(&tip.commit),
            rounds.previous_head().map(str::to_owned),
        ));
        let unsettled = rounds.reviews_unsettled();
        let lost_push = (!goes_on)
            .then(|| rounds.lost_review_push(&tip.commit))
            .flatten();
        let refusal = rounds.refused_review().cloned();
        let skipped = reviews
            .candidates
            .iter()
            .filter(|t| rounds.tried(t) && !pending.iter().any(|p| p.id == t.id))
            .collect();
        let retry = rounds.review_retry(&pending);
        // Finishing an earlier round's replies doesn't use the new grant.
        if goes_on && addressing.as_ref().is_some_and(|files| !files.is_empty()) {
            *address = addressing.take();
        }
        if manual && (retrying.is_none() || addressing.is_some()) {
            // A person's ask goes on at once with the work a stopped try kept (#1588).
            retry.restart();
            // The ask takes every open thread, so the edits go on for all of them.
            if let Some((_, threads)) = &mut retry.review.edits {
                *threads = pending.iter().map(|thread| (*thread).clone()).collect();
            }
            let unanswered = retrying.as_ref().is_some_and(RequestedReview::unanswered);
            *retrying = Some(RequestedReview {
                head: tip.commit.clone(),
                comments: reviews::review_key(&pending),
                allow: addressing.unwrap_or_default(),
                started: false,
                asked: std::mem::take(retry_requested) || unanswered,
            });
        } else if moved_on && !matches!(&retry.review.edits, Some((head, _)) if *head == tip.commit)
        {
            // While only the threads changed, the edits on this head keep their wait.
            retry.follow_head();
        }
        if let Some(wait) = retry.waiting() {
            return Err(wait.clone());
        }
        if let Some((kept, unpushed)) = retry.unpushed() {
            // Only a head that shows the push arrived after all, or a new comment while no three
            // rounds in a row failed, starts another try without a person.
            let landed = kept.tip().is_some_and(|commit| *commit == tip.commit);
            let new = |thread: &ReviewThread| !unpushed.seen.iter().any(|id| id == thread.latest());
            if landed || (!unsettled && reviews.candidates.iter().any(new)) {
                retry.restart();
            }
        }
        if retry.done {
            *retrying = None;
            return Ok(ReviewPoll::NeedsPerson);
        }
        // The head and threads are read separately; a push can land between them.
        let status = match pulls.status(&share.name, opened.number).await {
            Ok(current) if current.head.as_ref() == Some(tip) => Box::new(current),
            Ok(_) => {
                report(
                    "waiting for GitHub to confirm the head before addressing reviews",
                    Some(Waiting::Github),
                );
                return Ok(ReviewPoll::RefreshHead);
            }
            Err(error) => {
                report(
                    &format!("couldn't confirm the head before addressing reviews: {error:#}"),
                    Some(Waiting::Github),
                );
                return Ok(ReviewPoll::RefreshHead);
            }
        };
        // The round fixes the tests CI says failed along with the comments (#4940). One that
        // only publishes work an earlier try checked looks for them right before its push.
        let mut review_ci = None;
        let works = retry.kept.is_none();
        let pushes = |kept: &KeptRound| kept.commit.is_some() && !kept.pushed;
        if retry.kept.as_ref().is_none_or(pushes)
            && let Some((labels, closes)) = ci
        {
            review_ci = Some(
                on_heap(|| {
                    self.read_review_ci(
                        pulls,
                        id,
                        share,
                        (opened.number, &tip.commit),
                        &status,
                        (labels, closes),
                        earlier,
                        works.then_some(&mut retry.review_ci),
                    )
                })
                .await,
            );
            if works {
                round = retry.review_ci.card(&round, &nth);
            }
        }
        let base = status.base;
        // Work a try already posted goes on, so its wait for a slot isn't an unstarted request:
        // another peer would take that as a new round and reply again to the threads it answered.
        let posted = retry.kept.as_ref().is_some_and(KeptRound::posted);
        let request = retrying
            .as_ref()
            .filter(|r| !r.started && !posted)
            .map(RequestedReview::kind);
        if let Some(asks) = self.pull_asks(id, task_id) {
            asks.request_over(|_| true);
            if retrying.as_ref().is_some_and(RequestedReview::unanswered) {
                asks.answer();
            }
        }
        let lost = lost_push.as_ref();
        let lost = lost.map_or_else(String::new, |lost| format!(". {lost}"));
        report(
            &format!(
                "{round}: addressing {} review comments{lost}",
                pending.len()
            ),
            None,
        );
        let resends = retry.resends(&tip.commit);
        let allow = match retrying {
            Some(request) => {
                request.started = true;
                request.allow.as_slice()
            }
            None => &[],
        };
        retry.review.granted |= !allow.is_empty();
        retry.refusal = refusal;
        let watch = ReviewWatch {
            pulls,
            number: opened.number,
            tip,
            acts_on,
            skipped,
            asks: self.pull_asks(id, task_id),
            ci: review_ci,
        };
        let mut reviewing: Vec<_> = pending.iter().map(|t| (*t).clone()).collect();
        // On the heap, or the round would be part of this future and of each that holds it: the
        // merge before its push overflowed a worker thread's stack in a debug build.
        let result = on_heap(|| {
            self.address_pull_reviews(
                &watch,
                id,
                task_id,
                share,
                opened,
                base.as_deref(),
                original,
                signed,
                &mut reviewing,
                allow,
                request,
                &round,
                retry,
                statuses,
            )
        })
        .await;
        let mut tried: Vec<_> = reviewing.iter().collect();
        let mut change_note = String::new();
        let mut push_failed = None;
        let mut unpushed_commit = None;
        // The failed tests its push left failing (#4940).
        let mut failing = Vec::new();
        let result = result.map_err(|error| {
            if resends {
                retry.before_push(error)
            } else {
                error
            }
        });
        // The round's comment names the commit it pushed, also when it then ends needing a
        // person (#1588).
        let (based_on, pushed, head, summary, mark, needs_person, fact) = match result {
            Ok(ReviewEnd::Restart) => {
                // Keep a manual ask past the round limit, but never its old head's file grants.
                if let Some(request) = retrying {
                    request.started = false;
                    request.allow.clear();
                }
                rounds.move_review_retry(&pending, &tried);
                return Ok(ReviewPoll::Restart);
            }
            Ok(ReviewEnd::Retargeted) => return Ok(ReviewPoll::RefreshHead),
            Ok(
                ended @ (ReviewEnd::BaseMerged | ReviewEnd::HeadMoved(_) | ReviewEnd::Unanswered),
            ) => {
                let mut changes = std::mem::take(&mut retry.review);
                *retry = RetryRound::default();
                changes.head_moved |= !matches!(ended, ReviewEnd::Unanswered);
                if let ReviewEnd::HeadMoved(to) = ended {
                    changes.moved_to = Some(to);
                }
                if changes.left.is_empty() && changes.continued.is_empty() && !changes.head_moved {
                    return Ok(ReviewPoll::RefreshHead);
                }
                // No safe push on the new head. Not even the unchanged threads got replies.
                tried.clear();
                change_note = review_change_note(&changes, false, false);
                (
                    tip.commit.clone(),
                    None,
                    None,
                    String::new(),
                    true,
                    false,
                    None,
                )
            }
            Ok(ReviewEnd::Done(done)) => {
                let done = *done;
                failing = done.failing;
                *retry = RetryRound::default();
                rounds.review_done();
                tried.retain(|thread| !done.changes.left.skips(&thread.id));
                change_note =
                    review_change_note(&done.changes, done.pushed.is_some(), !tried.is_empty());
                (
                    done.based_on,
                    done.pushed.clone(),
                    done.pushed,
                    done.summary,
                    true,
                    done.needs_person,
                    done.fact,
                )
            }
            // A try the machine or GitHub's connection stopped waits for a later one, which
            // goes on with the model's checked work if the try kept it (#1588).
            Err(error) if retry.defer_transient(&error, pulls) => {
                let wait = retry.scheduled().clone();
                // A try that stopped before it took the edits up leaves them as they were.
                if retry.review.edits.is_none() {
                    retry.review.edits =
                        self.review_edits(id, task_id, retry.kept.is_some(), tip, &reviewing);
                }
                // A later try must find the kept work under the revised thread key,
                // including after some replies have already landed (#1588).
                let posted = retry.kept.as_ref().is_some_and(KeptRound::posted);
                rounds.move_review_retry(&pending, &tried);
                if let Some(request) = retrying {
                    request.comments = reviews::review_key(&tried);
                    // Its request waits for its round again, and goes with the step if that
                    // moves (#4476). One with file grants doesn't: they are this try's only.
                    if wait.sign_in().is_some() && !posted {
                        let kind = request.kind();
                        request.started = kind == RoundRequest::GrantedReviews;
                        if let Some(asks) = self.pull_asks(id, task_id) {
                            asks.request_waits(kind);
                        }
                    }
                }
                return Err(wait);
            }
            Err(error) => {
                push_failed = error.downcast_ref::<PushFailed>().map(PushFailed::refusal);
                let mut summary = format!("review comments need a person: {}", why_failed(&error));
                statuses
                    .set(&tip.commit, CommitStatus::Failure, &summary)
                    .await;
                // Work whose push failed stays with the round for a later try (#4604).
                let mut worked_on = tip.commit.clone();
                let kept = match &mut retry.kept {
                    Some(kept) if push_failed.is_some() => {
                        worked_on.clone_from(&kept.head);
                        let lessons = self.lessons_repair(id, task_id).is_some();
                        summary += &format!("\n\n{}", kept.kept_words(lessons));
                        // As when GitHub's connection failed, its comment has no marker then.
                        if Stop::of(&error).is_none() {
                            unpushed_commit = kept.tip().cloned();
                        }
                        if let Some(unpushed) = &mut kept.unpushed {
                            if let Some(why) = &push_failed {
                                unpushed.why.clone_from(why);
                            }
                            let seen = reviews.candidates.iter().chain(&reviewing);
                            unpushed.seen = seen.map(|t| t.latest().to_owned()).collect();
                        }
                        retry.done = true;
                        None
                    }
                    kept => kept.take(),
                };
                // A grant that waits for the kept work would ask for its push at each poll.
                if push_failed.is_some()
                    && let Some(files) = address.take().filter(|files| !files.is_empty())
                {
                    summary += &format!(
                        "\n\nThe permission to change {} wasn't used, as this try only pushed the \
                         kept commit: give it again once that commit is pushed or dropped.",
                        conflicts_named(&files)
                    );
                }
                if !allow.is_empty() {
                    summary += &format!(
                        "\n\nThe owner requested permission for this round to change {}.",
                        conflicts_named(allow)
                    );
                }
                // A round whose every try stopped so doesn't count, unless it pushed or replied
                // before it stopped: its comment doesn't mark its threads as tried. Nor does a
                // lessons repair round whose change wasn't pushed (#3188), or a round that failed
                // only to push its checked work (#4604): it answered none of them. A fix it
                // pushed is still a development fact (#1550).
                let posted = kept.as_ref().is_some_and(KeptRound::posted);
                let still_failing = retry.review_ci.remaining.clone();
                let lessons_blocked = format!("{error:#}").contains(crate::pulls::LESSONS_BLOCKED);
                let count = posted
                    || (Stop::of(&error).is_none() && !lessons_blocked && push_failed.is_none());
                if count {
                    tried.retain(|thread| !retry.review.left.skips(&thread.id));
                    *retry = RetryRound::default();
                } else {
                    // A person's retry goes on from the edits, with what the round learned.
                    if retry.review.edits.is_none() && push_failed.is_none() {
                        retry.review.edits =
                            self.review_edits(id, task_id, kept.is_some(), tip, &reviewing);
                    }
                    rounds.move_review_retry(&pending, &tried);
                }
                let (based_on, pushed, fact) = match kept {
                    Some(kept) => {
                        let tip = kept.tip().cloned().filter(|_| kept.pushed);
                        failing = kept.failing.unwrap_or(still_failing);
                        let fact = kept.fact.filter(|_| kept.pushed);
                        (kept.head, tip, fact)
                    }
                    None => (worked_on, None, None),
                };
                (based_on, pushed, None, summary, count, true, fact)
            }
        };
        *retrying = None;
        if lost_push.is_some() {
            rounds.told_lost_review();
        }
        let basis = pull_work_basis(original, &based_on, pushed.as_deref(), merger);
        let lost_push = lost_push.unwrap_or_default();
        let report = [change_note.as_str(), &summary, &lost_push, &basis]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let report = crate::redact::redact(&report).0;
        let mut body = report.clone();
        // The files the owner granted its rounds so far, for the step's output wherever it ends.
        if let Some(asks) = self.pull_asks(id, task_id)
            && let Some(marker) = reviews::grants_marker(
                &opened.url,
                &asks.round_grants.lock().unwrap(),
                self.endpoint.secret_key(),
            )
        {
            body += &format!("\n\n{marker}");
        }
        if let Some(commit) = unpushed_commit {
            let marker = rounds.push_failed(&tried, commit).marker();
            body += &format!("\n\n{marker}");
        } else if mark {
            // Its marker is the comment's last line.
            let unanswered = tried.is_empty();
            if unanswered {
                // Keep the original key for the marker, not the new comments left open.
                tried.extend(&reviewing);
            }
            let mut started = rounds.start(&tried, pushed.clone(), unanswered);
            rounds.leave_failing(&mut started, &based_on, failing.clone());
            body += &format!("\n\n{}", started.marker());
        }
        let posted = match retry_transient(Repeat::IfUnsent, || {
            pulls.comment(&share.name, &tip.id, &body)
        })
        .await
        {
            Ok(()) => report,
            Err(error) => format!("{report}; couldn't comment on GitHub: {error:#}"),
        };
        // Wait for the pushed changes' checks, a fresh thread list or a real blocker.
        let (mut note, kind) = match &head {
            Some(commit) => (
                pushed_wait(commit, "Address review comments"),
                Waiting::Github,
            ),
            None if !needs_person => ("checking the open review threads".into(), Waiting::Github),
            None => (
                crate::redact::redact(summary.lines().next().unwrap_or_default()).0,
                Waiting::Person,
            ),
        };
        if !change_note.is_empty() {
            note += &format!(". {change_note}");
        }
        if pushed.is_some() && !failing.is_empty() {
            note += &format!(". {}", left_failing_note(&failing));
        }
        let note = format!("{note}{ignored}");
        let mut round = crate::retro::PullRound::review(pushed.is_some());
        round.push_failed = push_failed;
        self.pull_round_ended(id, task_id, opened, &note, kind, &posted, round, fact);
        *last_note = note;
        Ok(match head {
            Some(commit) => ReviewPoll::Pushed(commit),
            None if needs_person => ReviewPoll::NeedsPerson,
            // The old snapshot still lists the threads just answered or left to the
            // next round. Don't announce a person wait from it.
            None => ReviewPoll::RefreshThreads,
        })
    }

    /// What a stopped review round's next try goes on from when it has no checked work: the
    /// head and `threads` its edits were for, if the round handed any on.
    fn review_edits(
        &self,
        id: &EndpointId,
        task_id: u64,
        checked: bool,
        tip: &PullHead,
        threads: &[ReviewThread],
    ) -> Option<(String, Vec<ReviewThread>)> {
        let handed = !checked && self.pull_asks(id, task_id)?.keeps_round();
        handed.then(|| (tip.commit.clone(), threads.to_vec()))
    }

    /// A try of a review round. If only clean merges of the base move the head, the round
    /// carries its checked fixes onto it; without checked work it starts again there, and work
    /// it already posted goes on. Anything else that moves the head stops it.
    #[allow(clippy::too_many_arguments)]
    async fn address_pull_reviews(
        &self,
        watch: &ReviewWatch<'_>,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        base: Option<&str>,
        original: &str,
        signed: &Evidence,
        reviewing: &mut Vec<ReviewThread>,
        allow: &[String],
        request: Option<RoundRequest>,
        round: &str,
        retry: &mut RetryRound,
        statuses: &mut PullStatuses<'_>,
    ) -> Result<ReviewEnd> {
        let pulls = watch.pulls;
        let tip = watch.tip;
        // From here a pause or a move finds the request still waiting, not a round that began.
        if request.is_some()
            && let Some(asks) = self.pull_asks(id, task_id)
        {
            *asks.pending_round.lock().unwrap() = request;
        }
        let plural = if reviewing.len() == 1 { "" } else { "s" };
        statuses
            .set(
                &tip.commit,
                CommitStatus::Pending,
                &format!("Addressing {} review comment{plural}", reviewing.len()),
            )
            .await;
        if request.is_some() {
            self.pull_progress(
                id,
                task_id,
                opened,
                &format!(
                    "review round asked for: waiting for a slot on {}",
                    self.name
                ),
            );
        }
        let _slot = self
            .take_round_slot(id, task_id, &share.name, round, request)
            .await;
        let (access, active) = self.pull_update_access(id, share)?;
        let (repo, mut creds) = pulls.merge_repository(&share.name).await?;
        if repo.path.canonicalize()? != share.path.canonicalize()? {
            bail!("the linked clone isn't the shared folder");
        }
        let remote = creds
            .fetch_pr_branch(&repo, &tip.branch)
            .await
            .map_err(|error| retry.before_push(error))?;
        let mut wt = Worktree::for_pull_request(
            &repo.path,
            &self.worktrees_dir.join(&share.name),
            &tip.branch,
            &tip.commit,
        )
        .await?;
        wt.commit_as_owner(self.commit_author.as_deref(), &share.name)
            .await;
        let _workspace = self.workspaces.worktree(&wt.path, statuses.leftovers);
        let read = || retry_transient(Repeat::Safe, || pulls.status(&share.name, opened.number));
        let restart = |head: String, retry: &mut RetryRound| {
            let base = base.unwrap_or("the base branch");
            retry.follow_base_merge(base, &head)?;
            let short: String = head.chars().take(7).collect();
            let note = format!(
                "head moved ({base} merged in): addressing the comments again on `{short}`"
            );
            self.pull_progress(id, task_id, opened, &crate::redact::redact(&note).0);
            Ok(ReviewEnd::Restart)
        };
        // A round that starts again on a clean merge of the base takes over only that head: a
        // push since then is checked against it, though the step already follows the new one.
        let mut verified = PullHead {
            id: tip.id.clone(),
            branch: tip.branch.clone(),
            commit: retry
                .restarts_on
                .clone()
                .unwrap_or_else(|| tip.commit.clone()),
        };
        if remote != tip.commit || verified.commit != tip.commit {
            // The head moved: a deferred try could start on one we couldn't verify.
            let short: String = remote.chars().take(7).collect();
            let current = read()
                .await
                .with_context(|| {
                    format!(
                        "head moved to `{short}` while addressing comments; couldn't read the \
                         pull request"
                    )
                })
                .map_err(WorkFailed::hold)?;
            let kept = retry.kept.as_ref();
            let posted = kept.is_some_and(KeptRound::posted);
            let carries = !posted && kept.is_some_and(|kept| kept.head == verified.commit);
            match review_head(&mut wt, &repo, &creds, &verified, base, current, read)
                .await
                .map_err(WorkFailed::hold)?
            {
                // Only clean merges of the base since: the try starts on the head it follows.
                ReviewHead::BaseMerged(head) if head == tip.commit => {
                    wt.reset_to(&head).await?;
                    verified.commit = head;
                }
                // The loop below carries the checked work onto the merge.
                ReviewHead::BaseMerged(_) if carries => {}
                ReviewHead::BaseMerged(head) => return restart(head, retry),
                ReviewHead::Moved(to) if posted => return Err(moved_after_posting(&to)),
                ReviewHead::Moved(to) => return Ok(ReviewEnd::HeadMoved(to)),
                ReviewHead::Current => {
                    bail!("the fetched branch is not at GitHub's reported review head")
                }
            }
        }
        retry.restarts_on = None;
        // A try that a failure stopped after the model's checked work goes on with that work,
        // without running the model again (#1588).
        match retry.kept.as_mut().map(|kept| kept.on_head(&tip.commit)) {
            None | Some(KeptOn::GoesOn) => {}
            // The head moved before the round pushed or replied: the model works on the new one.
            // What the old one's work was refused no longer counts.
            Some(KeptOn::Redo) => retry.discard_review_work(),
            Some(KeptOn::Has(on)) => {
                if wt.commit_on(&on, &tip.commit).await?.is_none() {
                    let short: String = on.chars().take(7).collect();
                    bail!(
                        "the pull request's head no longer has `{short}`, which the round's \
                         last try pushed or replied about"
                    );
                }
            }
        }
        let look = async |wt: &mut Worktree,
                          creds: &GithubCredentials,
                          on: &PullHead|
               -> Result<ReviewHead> {
            let current = read().await?;
            // Once a move is known, even a failed fetch must not let a deferred try
            // discard the old head and start on one we couldn't verify.
            review_head(wt, &repo, creds, on, base, current, read)
                .await
                .map_err(WorkFailed::hold)
        };
        let (mut merged, mut handed) = if retry.kept.is_some() {
            let note = format!(
                "{round}: going on with its last try's checked work, without running the model \
                 again"
            );
            self.pull_progress(id, task_id, opened, &note);
            (None, None)
        } else {
            match retry.review.edits.take() {
                Some((head, threads)) if head == tip.commit => {
                    // Comments that came while the try waited revise the round, within its limit.
                    let (_, current) = match watch.read(&share.name).await {
                        Ok(read) => read,
                        Err(error) => {
                            retry.review.edits = Some((head, threads));
                            return Err(error);
                        }
                    };
                    let before: Vec<_> = threads.iter().collect();
                    let changes = ThreadChanges::between(&before, &current);
                    let can_continue = allow.is_empty() && !retry.review.granted;
                    if !changes.is_empty() {
                        if retry.updates.review(&changes, can_continue) {
                            reviewing.clone_from(&threads);
                            retry.revise_reviews(reviewing, changes);
                        } else if reviews::review_key(&reviewing.iter().collect::<Vec<_>>())
                            != reviews::review_key(&before)
                        {
                            // The round took other threads, and can't revise the edits for
                            // them: it never pushes them, and its model starts without them.
                            retry.discard_review_work();
                            retry.review.granted = !allow.is_empty();
                            retry.updates.left = false;
                            if let Some(asks) = self.pull_asks(id, task_id) {
                                asks.drop_kept();
                            }
                        }
                    }
                }
                Some(_) => retry.discard_review_work(),
                None => {}
            }
            if let Some(refusals) = &retry.review_refusals {
                refusals.granted(allow);
            }
            let (merged, fetched) = Self::merge_pull_base_at(&repo, &creds, &mut wt, base).await?;
            retry.pull_changes = wt
                .pull_proofkin_files(fetched.as_deref(), &tip.commit)
                .await?;
            // It hands on its work if the step moves while it runs, and goes on with the work
            // the peer it moved from handed on for it (#1600).
            self.kept_can_be_read(id, task_id, &tip.commit, None)?;
            let threads_key = reviews::review_key(&reviewing.iter().collect::<Vec<_>>());
            let handed = self
                .carry_round(
                    id,
                    task_id,
                    opened,
                    round,
                    &mut wt,
                    &tip.commit,
                    None,
                    threads_key,
                    (&retry.pull_changes, allow),
                    &mut retry.updates,
                )
                .await;
            if handed.is_none() {
                retry.discard_review_work();
            }
            (merged, handed)
        };
        let mut problems = Vec::new();
        retry.model.limit = pulls.maintenance_model_limit();
        loop {
            if retry.kept.is_none() {
                // A lessons repair pushes only what its rules allow, and replies to nothing when
                // it doesn't (#2816): its model runs again, told why, when its change breaks a
                // lesson line rule (#3032), as often in all of the round's tries.
                let worked: Result<KeptRound> = Box::pin(async {
                    loop {
                        let threads: Vec<_> = reviewing.iter().collect();
                        if !retry.review.continued.is_empty() {
                            self.carry_revised_round(
                                id,
                                task_id,
                                &mut wt,
                                &tip.commit,
                                None,
                                reviews::review_key(&threads),
                                retry.updates.continued(),
                            );
                        }
                        let result = self
                            .run_pull_task(
                                id,
                                task_id,
                                access,
                                &active,
                                &wt,
                                PullTask::Reviews(&threads, allow, Some(watch)),
                                round,
                                signed,
                                retry,
                                pulls.maintenance_check_timeout(),
                                handed.take(),
                            )
                            .await;
                        let result = match result {
                            Ok(result) => result,
                            Err(error) => {
                                let changes = if error.is::<CiLimited>() {
                                    None
                                } else {
                                    let changes = error.downcast::<ThreadChanges>();
                                    Some(changes.map_err(WorkFailed::hold)?)
                                };
                                if self.pull_update_access(id, share)?.0 < access {
                                    bail!(
                                        "the requester's access changed while addressing comments"
                                    );
                                }
                                match changes {
                                    Some(changes) => retry.revise_reviews(reviewing, changes),
                                    // Its edits are gone: the model starts on the threads again.
                                    None => {
                                        retry.review.continued.clear();
                                        retry.failures.clear();
                                    }
                                }
                                continue;
                            }
                        };
                        let trusted = self.trusted_review_logins(&creds.user);
                        let fixes_tests = !retry.review_ci.tests().is_empty();
                        let kept = kept_review(
                            &wt,
                            tip,
                            &opened.url,
                            self.endpoint.secret_key(),
                            base,
                            &threads,
                            merged.clone(),
                            result,
                            access,
                            &trusted,
                            fixes_tests,
                        )
                        .await?;
                        let from = merged.as_deref().unwrap_or(&tip.commit);
                        if let Some(commit) = &kept.commit
                            && self
                                .check_lessons_round(
                                    id,
                                    task_id,
                                    opened,
                                    &wt,
                                    from,
                                    commit,
                                    &mut retry.lessons_retried,
                                )
                                .await?
                        {
                            retry.failures.clear();
                            continue;
                        }
                        return Ok(kept);
                    }
                })
                .await;
                let kept = match worked {
                    Ok(kept) => kept,
                    Err(error) if Stop::of(&error).is_some() => return Err(error),
                    // A move or closure meanwhile matters more than why the work failed.
                    Err(error) => match look(&mut wt, &creds, &verified).await {
                        Ok(ReviewHead::BaseMerged(head)) => return restart(head, retry),
                        Ok(ReviewHead::Moved(to)) => return Ok(ReviewEnd::HeadMoved(to)),
                        Err(moved) if moved.is::<WorkFailed>() => return Err(moved),
                        Ok(ReviewHead::Current) | Err(_) => return Err(error),
                    },
                };
                retry.kept = Some(kept);
            }
            let kept = retry
                .kept
                .as_mut()
                .expect("the round's checked work is kept");

            // Don't resolve conflicts or run checks for a late merge on an obsolete head.
            let mut status = read().await?;
            if let Some(commit) = kept.commit.clone()
                && !kept.pushed
                && !kept.resends()
                && status.state == "OPEN"
                && status.head.as_ref() == Some(&verified)
                && (!retry.review.head_moved || status.base.as_deref() == base)
            {
                // The base's latest commit goes in right before the push (#2804): a later try,
                // after a push that failed, merges it again if it moved on.
                let late = on_heap(|| {
                    self.merge_base_before_push(
                        id,
                        task_id,
                        Push::Review(opened, original, &mut retry.loaded),
                        kept.access,
                        &active,
                        &mut wt,
                        signed,
                        (&repo, &creds),
                        base,
                        &commit,
                        kept.late.take(),
                        None,
                        &mut retry.passed_trees,
                        pulls.maintenance_check_timeout(),
                    )
                })
                .await;
                let late = match late {
                    Ok(late) => late,
                    Err(error) => {
                        return Err(self
                            .keep_checked_work(id, task_id, &mut wt, kept, error)
                            .await);
                    }
                };
                // A check changed the merge's checks left to the pull request's CI after it timed
                // out here (#3365): the replies to the threads the round fixed say so, as they say
                // it of the round's own checks.
                if let Some(note) = timed_out_note(&late.timed_out) {
                    for reply in kept.replies.iter_mut().filter(|reply| {
                        !reply.replied
                            && reply.body.starts_with(FIXED_IN)
                            && !reply.body.ends_with(&note)
                    }) {
                        reply.body = format!("{} {note}", reply.body.trim_end());
                    }
                }
                kept.late = Some(late);
                if let Some(asks) = self.pull_asks(id, task_id) {
                    asks.drop_kept();
                }
                status = read().await?;
            }
            // A test that failed in CI since the work's checks runs on the commit it pushes
            // (#4940), then again any that failed while that ran. The threads are read after.
            let mut limited = false;
            while kept.commit.is_some()
                && !kept.posted()
                && status.state == "OPEN"
                && status.head.as_ref() == Some(&verified)
                && (!retry.review.head_moved || status.base.as_deref() == base)
                && kept.retargeted(status.base.as_deref()).is_none()
            {
                let late = on_heap(|| {
                    self.run_late_failures(
                        id,
                        task_id,
                        watch,
                        (access, &active),
                        &mut wt,
                        (&verified.commit, &status),
                        kept,
                        (&mut retry.review_ci, retry.failing_splits),
                        pulls.maintenance_check_timeout(),
                    )
                });
                match late.await? {
                    LateFailures::None => break,
                    LateFailures::Ran => status = read().await?,
                    LateFailures::Limited => {
                        limited = true;
                        break;
                    }
                }
            }
            if limited {
                // Nothing tells its edits for the tests from the others: the model starts on the
                // threads again, on the head it started on if that is still the head.
                if retry.review.head_moved {
                    return Ok(ReviewEnd::Unanswered);
                }
                merged = kept.merged.clone();
                wt.reset_to(merged.as_deref().unwrap_or(&tip.commit))
                    .await?;
                retry.discard_review_work();
                retry.failures.clear();
                self.carry_revised_round(
                    id,
                    task_id,
                    &mut wt,
                    &tip.commit,
                    None,
                    reviews::review_key(&reviewing.iter().collect::<Vec<_>>()),
                    retry.updates.continued(),
                );
                continue;
            }
            // The model's checked work is kept if a call to GitHub fails for a moment now: each is
            // made again a few times first, and a later try goes on with the work (#1588). The
            // merge's checks took their time too.
            if kept.retargeted(status.base.as_deref()).is_some() {
                return Ok(ReviewEnd::Retargeted);
            }
            let retargeted = retry.review.head_moved && status.base.as_deref() != base;
            let checked = review_head(&mut wt, &repo, &creds, &verified, base, status, read)
                .await
                .map_err(WorkFailed::hold)?;
            let current = match watch.threads(&share.name).await {
                Ok(current) => Some(current),
                Err(error) if matches!(checked, ReviewHead::Current) => return Err(error),
                // The move decides first. Work carried onto it reads the threads again.
                Err(_) => None,
            };
            let (still_allowed, _) = self.pull_update_access(id, share)?;
            if still_allowed < kept.access {
                bail!("the requester's access changed while addressing comments");
            }
            // The peer that opened a thread checks its fix on the head the round leaves, unless
            // it already reviewed that head or won't (#4770). The rest the round resolves.
            if let (Some(current), Some(asks)) = (&current, &watch.asks) {
                let checkers = asks.fix_checkers();
                let head = kept.tip().unwrap_or(&tip.commit).clone();
                for reply in kept.replies.iter_mut().filter(|reply| !reply.replied) {
                    let checker = current.checker_of(&reply.thread.id, &checkers, &head);
                    reply.checked = reply.resolve && checker.is_some();
                }
            }
            let changes = current.and_then(|current| kept.match_threads(&current).err());
            if retargeted || !matches!(checked, ReviewHead::Current) {
                retry.review.left = changes.unwrap_or_default();
                let posted = kept.posted();
                let head = match checked {
                    ReviewHead::BaseMerged(head) => head,
                    ReviewHead::Moved(to) if posted => return Err(moved_after_posting(&to)),
                    ReviewHead::Moved(to) => return Ok(ReviewEnd::HeadMoved(to)),
                    ReviewHead::Current if posted => {
                        bail!("the pull request's base changed while addressing comments")
                    }
                    ReviewHead::Current => return Ok(ReviewEnd::Unanswered),
                };
                if posted {
                    return restart(head, retry);
                }
                // Carry only checked fixes that still have an unchanged thread to answer.
                let carries = kept.commit.is_some()
                    && kept
                        .replies
                        .iter()
                        .any(|reply| !retry.review.left.skips(&reply.thread.id))
                    && !retry.review.granted
                    && self.lessons_repair(id, task_id).is_none();
                if !carries {
                    return Ok(ReviewEnd::BaseMerged);
                }
                let onto = base.unwrap_or("the base branch");
                retry.count_base_merge(onto, &head)?;
                let short: String = head.chars().take(7).collect();
                let note = format!(
                    "head moved ({onto} merged in): carrying the checked work onto `{short}`"
                );
                self.pull_progress(id, task_id, opened, &crate::redact::redact(&note).0);
                let kept = retry
                    .kept
                    .as_mut()
                    .expect("the round's checked work is kept");
                let Some((merged, timed_out)) = on_heap(|| {
                    self.review_on_new_head(
                        id,
                        task_id,
                        &active,
                        &mut wt,
                        signed,
                        &head,
                        kept,
                        &mut retry.loaded,
                        &mut retry.passed_trees,
                        pulls.maintenance_check_timeout(),
                    )
                })
                .await?
                else {
                    return Ok(ReviewEnd::BaseMerged);
                };
                let note = timed_out_note(&timed_out);
                for reply in &mut kept.replies {
                    if let Some(body) = reply.body.strip_prefix(FIXED_IN) {
                        reply.body = format!("{FIXED_IN}{}{}", &merged[..7], &body[7..]);
                        if let Some(note) = &note
                            && !reply.body.ends_with(note)
                        {
                            reply.body += &format!(" {note}");
                        }
                    }
                }
                verified.commit.clone_from(&head);
                kept.head = head;
                kept.merged = None;
                kept.commit = Some(merged);
                kept.late = None;
                kept.unpushed = None;
                retry.review.head_moved = true;
                continue;
            }
            let changes = changes.unwrap_or_default();
            // An owner's one-off grant cannot pass to a new comment. Once posted, only
            // finish the outstanding replies; never redo or republish the commit.
            // Nor does a push that failed run the model: the next round takes what is new (#4604).
            let can_continue = !retry.review.granted
                && !retry.review.head_moved
                && !kept.posted()
                && !kept.resends();
            if !changes.is_empty() && retry.updates.review(&changes, can_continue) {
                merged = retry.resume_edits(&mut wt).await?;
                retry.revise_reviews(reviewing, changes);
                continue;
            }
            retry.review.left = changes;
            // A round that fixed only failed tests has no such reply, and pushes them (#4940).
            let fixes_closed = {
                let fixed = |reply: &&KeptReply| reply.body.starts_with(FIXED_IN);
                let left = &retry.review.left.unavailable;
                let mut fixes = kept.replies.iter().filter(fixed).peekable();
                fixes.peek().is_some() && fixes.all(|reply| left.contains(&reply.thread.id))
            };
            if !kept.posted() && kept.commit.is_some() && fixes_closed {
                // All the fixes were for threads that closed or became ineligible. Nothing tells
                // those edits from a failed test's, which is left to a CI fix.
                // Other threads may still need a decline or an already-fixed reply.
                kept.commit = None;
                kept.late = None;
                kept.fact = None;
                for reply in &mut kept.replies {
                    reply.dropped = reply.body.starts_with(FIXED_IN);
                }
            }
            if kept.commit.is_some() && !kept.pushed {
                let push = self.push_kept(
                    pulls,
                    id,
                    task_id,
                    share,
                    (&tip.branch, base),
                    (&repo, &mut creds),
                    kept,
                );
                let pushed = match push.await {
                    Ok(pushed) => pushed,
                    // The lease can catch a push after the last read of the head.
                    Err(error) if branch_moved(&error) => {
                        let moved = look(&mut wt, &creds, &verified).await.map_err(|error| {
                            if error.is::<WorkFailed>() {
                                return error;
                            }
                            // The head moved, though GitHub doesn't say what moved it: a later
                            // try would take it over unseen.
                            WorkFailed::hold(error.context(
                                "head moved while addressing comments: GitHub refused the \
                                 round's push; couldn't read the pull request",
                            ))
                        })?;
                        match moved {
                            // Carry the work onto the merge, with the threads as they are now.
                            ReviewHead::BaseMerged(_) => continue,
                            ReviewHead::Moved(to) => return Ok(ReviewEnd::HeadMoved(to)),
                            ReviewHead::Current => return Err(error),
                        }
                    }
                    Err(error) => return Err(error),
                };
                if let Err(error) =
                    Self::record_pull_update(&wt, opened.number, original, &pushed).await
                {
                    problems.push(format!("couldn't advance the local branch: {error:#}"));
                }
            }
            break;
        }
        let kept = retry
            .kept
            .as_mut()
            .expect("the round's checked work is kept");
        // The tests that still fail on the pushed commit, also of a push whose answer was lost
        // (#4940).
        let known = kept.failing.as_deref().unwrap_or_default();
        let mut failing = retry.review_ci.remaining.clone();
        failing.retain(|test| !known.contains(test));
        if kept.pushed && !failing.is_empty() {
            kept.report += &format!("\n\n{}.", left_failing_note(&failing));
            kept.failing.get_or_insert_default().extend(failing);
        }
        if let Some(commit) = kept.commit.clone() {
            let pushed = kept.tip().cloned().unwrap_or(commit);
            statuses
                .set(&pushed, CommitStatus::Success, &kept.status)
                .await;
        }
        for reply in &mut kept.replies {
            if retry.review.left.skips(&reply.thread.id) {
                continue;
            }
            let path = conflicts_named(std::slice::from_ref(&reply.thread.path));
            if !reply.replied {
                let body = if reply.checked {
                    reviews::unresolving_body(&reply.body)
                } else {
                    reply.body.clone()
                };
                let replied = retry_transient(Repeat::IfUnsent, || {
                    pulls.reply_to_review(&share.name, &reply.thread.id, &body)
                })
                .await;
                if let Err(error) = replied {
                    let error = error.context(format!("couldn't reply to {path}"));
                    // While GitHub's connection keeps failing, the try stops: its next try
                    // replies to the threads left (#1588).
                    if Stop::of(&error).is_some() {
                        return Err(error);
                    }
                    problems.push(format!("{error:#}"));
                    continue;
                }
                reply.replied = true;
            }
            if reply.resolves() {
                let resolved = retry_transient(Repeat::Safe, || {
                    pulls.resolve_review(&share.name, &reply.thread.id)
                })
                .await;
                match resolved {
                    Ok(()) => reply.resolved = true,
                    Err(error) => {
                        let error = error.context(format!("couldn't resolve {path}"));
                        if Stop::of(&error).is_some() {
                            return Err(error);
                        }
                        problems.push(format!("{error:#}"));
                    }
                }
            }
        }
        let mut summary = if kept
            .replies
            .iter()
            .all(|reply| !retry.review.left.skips(&reply.thread.id))
        {
            format!("{}. {}", kept.status, kept.report)
        } else {
            format!(
                "Model report before the last thread update: {}",
                kept.report
            )
        };
        if let Some(note) = kept.late.as_ref().and_then(|late| late.note.as_deref()) {
            summary += &format!("\n\n{note}");
        }
        // A decline stays open, but don't announce a person wait from the old
        // snapshot when the next poll has fresh comments to address first.
        let more = !retry.review.left.new.is_empty()
            || !retry.review.left.changed.is_empty()
            || !retry.review.left.reopened.is_empty()
            || kept.replies.iter().any(|reply| reply.followed_up);
        if kept.commit.is_none()
            && !more
            && kept
                .replies
                .iter()
                .any(|reply| !reply.resolve && !retry.review.left.skips(&reply.thread.id))
        {
            problems.push(reviews::DECLINED_THREADS.to_owned());
        }
        if kept.commit.is_none() {
            let state = if !problems.is_empty() {
                summary = format!(
                    "review comments need a person: {}

{summary}",
                    problems.join("; "),
                );
                CommitStatus::Failure
            } else if more {
                CommitStatus::Pending
            } else {
                CommitStatus::Success
            };
            statuses.set(&tip.commit, state, &summary).await;
        } else if !problems.is_empty() {
            summary += &format!("\n\nreview comments need a person: {}", problems.join("; "));
        }
        let kept = retry.kept.take().expect("the round's checked work is kept");
        let pushed = kept.tip().cloned();
        let KeptRound {
            head,
            fact,
            failing,
            ..
        } = kept;
        Ok(ReviewEnd::Done(Box::new(ReviewTry {
            based_on: head,
            pushed,
            summary,
            needs_person: !problems.is_empty(),
            fact,
            changes: std::mem::take(&mut retry.review),
            failing: failing.unwrap_or_default(),
        })))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::evidence::CheckResult;
    use crate::llm::Provider;
    use crate::plan::{Plan, StepState};
    use crate::pulls::{MergedPullRequest, PullRequestCheck};
    use crate::runs::RunRecord;

    /// The most bytes [`Inner::poll_pull_reviews`]' future may take. It took 9,304 while it held
    /// [`Inner::address_pull_reviews`]' (8,376), and 2,576 now that that is on the heap, in a
    /// debug build on Windows.
    const REVIEW_POLL_FUTURE_LIMIT: usize = 3072;

    /// The size of the future `make` would make, which it never does.
    fn future_size<F: Future>(_make: impl FnOnce() -> F) -> usize {
        std::mem::size_of::<F>()
    }

    /// An argument of a call that is never made.
    fn arg<T>() -> T {
        unreachable!()
    }

    /// The future of a look at the review comments holds only a pointer to their round's, so
    /// neither it nor those that hold it take the round's size on a worker thread's stack
    /// (2 MiB), deep below which the round merges its base and runs checks (as in #2973).
    #[test]
    fn a_review_polls_future_stays_under_its_size_limit() {
        #[rustfmt::skip]
        let size = future_size(|| Inner::poll_pull_reviews(
            arg(), arg(), arg(), arg(), arg(), arg(), arg(), arg(), arg(), arg(),
            arg(), arg(), arg(), arg(), arg(), arg(), arg(), arg(), arg(), arg(),
            arg(),
        ));
        assert!(
            size <= REVIEW_POLL_FUTURE_LIMIT,
            "poll_pull_reviews' future takes {size} bytes, over its limit of \
             {REVIEW_POLL_FUTURE_LIMIT}: keep the round it awaits on the heap"
        );
    }

    fn spent_ci_fixes() -> MaintenanceRounds {
        let mut rounds = MaintenanceRounds::default();
        rounds.sync(&ReviewThreads::default());
        rounds.record_ci("first");
        rounds.record_ci("second");
        assert!(rounds.ci_needs_person("head"));
        rounds
    }

    #[test]
    fn a_stalled_head_can_take_mains_fix_without_another_ci_round() {
        let mut rounds = spent_ci_fixes();
        let before = rounds.budgets();
        let check = FailedCheck::named("test");
        let log = "TEST FAILED agents::shared";
        let main = MainFailures::from_issue(3604, "agents::shared", log);
        let retry = rounds.ci_retries.entry("head".into()).or_default();
        let checks = [check];
        assert_eq!(
            stalled_ci_wait(retry, main, &checks).as_deref(),
            Some(
                "`agents::shared` fails on main too (#3604): waiting for main's fix: #3604 is open. \
                 Re-running the jobs can't pick up main's fix."
            )
        );
        assert!(retry.main.waited_for(&checks));
        assert!(!retry.requested);
        assert!(rounds.can_fix_ci("head") && !rounds.has_ci_round("head"));
        assert!(!rounds.ci_needs_person("head"));
        assert_eq!(rounds.budgets(), before);
    }

    #[test]
    fn a_stalled_head_with_a_failure_besides_mains_still_needs_a_person() {
        let mut rounds = spent_ci_fixes();
        for _ in 0..3 {
            rounds.start(&[], None, false);
        }
        let log = "TEST FAILED agents::shared\nTEST FAILED agents::own";
        let main = MainFailures::from_issue(3604, "agents::shared", log);
        let retry = rounds.ci_retries.entry("head".into()).or_default();
        assert!(stalled_ci_wait(retry, main, &[FailedCheck::named("test")]).is_none());
        assert!(!rounds.can_fix_ci("head"));
        assert!(rounds.ci_needs_person("head") && rounds.can_ask_ci("head"));
    }

    #[test]
    fn a_retry_of_a_ci_fix_outlasts_looks_that_end_before_ci_but_not_its_head() {
        let mut retry = CiRetry::default();
        let mut requested = true;
        retry.keep(&mut requested);
        assert!(requested, "no card promised a CI fix");
        retry.head = Some("one".into());
        retry.keep(&mut requested);
        assert!(!requested, "the review poll can't take it");
        // The next look starts without having got to CI.
        retry.keep(&mut requested);
        assert!(retry.take("one"));
        assert!(!retry.take("one"), "one ask starts one CI fix");
        requested = true;
        retry.keep(&mut requested);
        assert!(!retry.take("two"));
        assert!(!retry.take("one"));
    }

    /// Issue #2853: the work a pull request step ships only deferred its `test` check, which
    /// fails on its worker without the change too, and its requester asked for no CI
    /// evidence. The step still signs the merged head's passing checks (`pull_request`), its
    /// output says what that CI decided as before, and `proofkin runs verify` accepts the
    /// saved record. A check that fails only with the change signs nothing, and neither does
    /// a failing CI.
    #[test]
    fn a_pull_request_step_signs_the_merged_heads_checks_for_work_that_only_deferred_checks() {
        let text = "claim: C-1 it works\n\
                    work @w:app verify=test claims=C-1 Do it\n\
                    ship after work pr @w:app";
        let (worker, boss) = (iroh::SecretKey::generate(), iroh::SecretKey::generate());
        let mut signed = Evidence::new(EvidenceKind::Task, "w", worker.public(), boss.public(), 1);
        signed.checks.push(CheckResult {
            name: "test".into(),
            command: "cargo test".into(),
            exit_code: Some(101),
            passed: false,
            fails_without_change: true,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1000,
            output: "boom".into(),
            cost: None,
        });
        let task = LlmTask::new(Provider::Copilot, "Open a pull request");
        assert!(!task.record_pull_request_checks && signed.left_to_ci.is_empty());
        assert!(crate::pulls::signs_merged_checks(&signed, false));
        let merged = |result: &str| MergedPullRequest {
            number: 7,
            head: "e8bf51e8".into(),
            checks: vec![PullRequestCheck {
                name: "CI / test".into(),
                required: true,
                result: result.into(),
                millis: Some(60_000),
            }],
        };
        let mut output = "Pull request #7 was merged".to_owned();
        let pull = merged_head_checks(&signed, &task, Some(merged("SUCCESS")), &mut output);
        let decided = crate::pulls::ci_decided(&["test".into()], &merged("SUCCESS"));
        assert_eq!(output, format!("Pull request #7 was merged\n\n{decided}"));
        let mut without_times = merged("SUCCESS");
        without_times.checks[0].millis = None;
        assert_eq!(pull, Some(without_times));

        let mut evidence =
            Evidence::new(EvidenceKind::Task, "w", worker.public(), boss.public(), 2);
        evidence.pull_request = pull;
        let ship = StepState::Done {
            peer: "w".into(),
            output: output.clone(),
            evidence: Some(evidence.sign(&output, &worker)),
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let plan = Plan::parse(text).unwrap();
        let states = BTreeMap::from([("ship".to_owned(), ship)]);
        let run = RunRecord::new("boss", &boss.public().to_string(), text, &plan, &states, 0);
        let saved: RunRecord = serde_json::from_str(&serde_json::to_string(&run).unwrap()).unwrap();
        let checks = saved.verify(None);
        assert_eq!(checks.len(), 1);
        assert!(checks[0].1.is_ok(), "{:?}", checks[0]);

        let mut failed = String::new();
        assert_eq!(
            merged_head_checks(&signed, &task, Some(merged("FAILURE")), &mut failed),
            None
        );
        signed.checks[0].fails_without_change = false;
        assert!(!crate::pulls::signs_merged_checks(&signed, false));
    }
}
