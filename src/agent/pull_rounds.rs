use std::collections::HashSet;
use std::collections::hash_map::Entry;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use iroh::EndpointId;

use super::moved_rounds::{Answer, Handed};
use super::tasks::{changed_left_to_ci, with_task_notes};
use super::{Inner, PullAsks, workspace};
use crate::authorship;
use crate::evidence::{
    CheckComparison, CheckComparisons, CheckProgress, CheckResult, Evidence, EvidenceKind,
    GitCommit, retry_prompt_with_ci, run_check_baseline, timed_out_note,
};
use crate::github::{GithubCredentials, Repeat, Repo, retry_transient, retry_wait};
use crate::llm::policy::{Workspace, WriteRefusals};
use crate::llm::{Access, ActivityReporter, LlmTask, Provider, Ran, TaskContext};
use crate::model_refusals;
use crate::protocol::{Phase, Progress, Waiting};
use crate::pulls::ci::rust::{RustChecks, clippy_job, runs_clippy};
use crate::pulls::ci::{
    CiComments, CiLimited, CiRerun, ClaimsFix, FlakeRerun, FlakeReruns, MainFailures, MainNotReady,
    NoCiChange, Rerun, ReviewChecks, nextest_failed, worth_judging,
};
use crate::pulls::claims::{Against, CLAIMS_GATE};
use crate::pulls::maintenance::{
    AT_LIMIT, CiInstructions, KeptRound, LateMerge, MachineStop, NEAR_TIMEOUT, PassedTree,
    PushFailed, RetryRound, RoundLimit, SignInStop, Stop, ThreadChanges, Unpushed, WorkFailed,
    branch_moved, failed_checks, stopped_here, why_failed,
};
use crate::pulls::reviews::{self, Decision, ReviewAnswer, ReviewThread, ReviewThreads, Since};
use crate::pulls::round_model::{About, RoundPick};
use crate::pulls::{
    CiLog, CommitStatus, Conflict, FailedCheck, LogWait, Opened, PullHead, PullRequestAsk,
    PullRequests, RoundRequest, TRY_ANOTHER_ROUND, Updated,
};
use crate::shares::{Share, effective_access};
use crate::step_activity::EventKind;
use crate::toolchain::Selection;
use crate::worktree::{
    BaseMerge, KeptCommit, PendingMerge, Worktree, conflicts_named, markers_named,
};

#[derive(Clone, Copy)]
pub(super) enum PullTask<'a> {
    /// The failed checks it fixes, each with its job's log as the round read it of the check's
    /// latest attempt (#2086), the one to look at first first; why their failing tests plainly
    /// fail because of the pull request's change, if they do (see [`plainly_caused`]); and the
    /// pull request's head that CI ran on.
    Ci(&'a [(FailedCheck, CiLog)], Option<&'a str>, &'a str),
    Conflicts(&'a PendingMerge),
    /// A fix commit after the merge of the named base, whose resolution failed its checks.
    Fix(&'a str, &'a UnverifiedMerge),
    /// The threads and this request's additional files, never shared with other rounds.
    Reviews(
        &'a [&'a ReviewThread],
        &'a [String],
        Option<&'a ReviewWatch<'a>>,
    ),
}

pub(super) struct ReviewWatch<'a> {
    pub(super) pulls: &'a dyn PullRequests,
    pub(super) number: u64,
    pub(super) tip: &'a PullHead,
    /// The accounts whose comments the round acts on, as its owner's settings say now.
    pub(super) acts_on: &'a (dyn Fn() -> Vec<String> + Send + Sync),
    pub(super) skipped: Vec<&'a ReviewThread>,
    /// What the step's requester says of it, the reviews it recorded among that.
    pub(super) asks: Option<std::sync::Arc<PullAsks>>,
    /// What it reads the pull request's failed tests with, when it fixes those too (#4940).
    pub(super) ci: Option<Box<ReviewChecks<'a>>>,
}

impl ReviewWatch<'_> {
    pub(super) async fn read(&self, share: &str) -> Result<(crate::pulls::Status, ReviewThreads)> {
        let current =
            retry_transient(Repeat::Safe, || self.pulls.status(share, self.number)).await?;
        Ok((current, self.threads(share).await?))
    }

    pub(super) async fn threads(&self, share: &str) -> Result<ReviewThreads> {
        let mut reviews = retry_transient(Repeat::Safe, || {
            self.pulls.review_threads(share, &self.tip.id, false)
        })
        .await?
        .context("the pull request's review threads are no longer available")?;
        if let Some(asks) = &self.asks {
            reviews.note_peer_reviews(&asks.peer_reviews());
        }
        reviews.hold_others(&(self.acts_on)());
        // A candidate left out as already tried isn't a new thread.
        reviews.candidates.retain(|now| {
            !self
                .skipped
                .iter()
                .any(|old| now.since(old) == Since::Unchanged)
        });
        Ok(reviews)
    }
}

impl RetryRound {
    /// Undo a late merge and expose the whole checked change as edits again. The revised
    /// model run and checks must see the original edits as well as any new ones (#4047).
    pub(super) async fn resume_edits(&mut self, wt: &mut Worktree) -> Result<Option<String>> {
        let kept = self.kept.as_ref().expect("the checked work is kept");
        let from = kept.merged.as_deref().unwrap_or(&kept.head);
        wt.reset_to(kept.commit.as_deref().unwrap_or(from)).await?;
        wt.continue_from(from).await?;
        self.failures.clear();
        Ok(self.kept.take().and_then(|kept| kept.merged))
    }
}

/// What a review round found in CI right before its push (see [`Inner::run_late_failures`]).
pub(super) enum LateFailures {
    /// CI names no failed test that the round's checked work didn't run.
    None,
    /// It ran those CI named since, which took its time: GitHub may say more by now.
    Ran,
    /// A comment limits the CI fix now, and the round's edits are for failed tests too.
    Limited,
}

/// A merge whose conflicts were resolved, but whose result needs a fix commit: its checks
/// failed, or the model changed files outside the conflicts, which the merge commit leaves out.
pub(super) struct UnverifiedMerge {
    checks: Vec<CheckResult>,
    outside: Vec<String>,
    /// After a clean merge in an update round (#2849): the checks its fix commit runs and
    /// leaves to the pull request's CI, which the round chose.
    update: Option<UpdateChecks>,
}

/// The checks of an update round on a clean merge of the base (see [`update_round_checks`]),
/// as a fix commit after that merge runs them too.
struct UpdateChecks {
    /// The step's own verify checks it runs, less those that fail on this worker at the base
    /// too.
    run: Vec<String>,
    /// Those it leaves to the pull request's CI, with those that fail at the base too.
    left: Vec<String>,
    /// The base commit merged in: a check that fails is run there too, and check `changed`
    /// selects the pull request's own tests since it.
    base: String,
}

/// What an update round's checks on a clean merge found (its `check_clean_merge`).
struct CleanMergeChecks {
    /// The merge-caused failures a fix commit fixes.
    unverified: Option<UnverifiedMerge>,
    /// Which checks ran on this worker, and which of them failed at the base too: the
    /// worker's, which the round doesn't fix.
    ran: Option<String>,
    /// What it left to the pull request's CI (see [`merge_verifies_note`]).
    left: Option<String>,
    /// The tracked files its checks changed: what they checked isn't the merge the round
    /// pushes then.
    changed: Vec<String>,
    /// The timeouts `ran` says it left to CI.
    timed_out: Vec<CheckResult>,
}

/// Opening and review pushes can leave a timeout to test CI. If a check still stops
/// the push, report load to the retry record that schedules the next try.
pub(super) enum Push<'a> {
    Opening(&'a mut Option<String>),
    Review(&'a Opened, &'a str, &'a mut Option<String>),
    Ci(&'a Opened, &'a str, &'a mut Option<String>, &'a mut bool),
    MainFix(&'a Opened, &'a str, &'a mut Option<String>, &'a mut bool),
    Strict(&'a Opened, &'a str),
}

enum MergeTimeout {
    LeaveToCi,
    WaitForLoad,
    Stop,
}

/// What a CI-fix round did.
pub(super) enum CiRound {
    /// The model's round ran on the failed checks named, and pushed its fix if it has one.
    Fixed(Option<String>, Vec<String>),
    /// A check timed out on the last try and another budgeted fix remains.
    NextFix,
    /// The failed jobs run again instead of spending a round.
    Reran(Vec<(String, CiRerun)>),
    /// Known flakes re-run once their run completes, which only a person can bring about.
    Person(String),
    /// Once it had its slot, its head had moved or no check failed there any more (#2086): it
    /// didn't run, and used none of the step's rounds.
    Dropped,
}

/// What a CI-fix round's work ended with, before its report.
enum CiWork {
    /// The pushed fix, the round's summary and its development fact for the boss (#1550).
    Fixed(String, String, Option<Box<crate::repo_lessons::Observed>>),
    Reran(Vec<(String, CiRerun)>),
    Waiting(String),
    Person(String),
    /// What the step waits for now that the round didn't run (#2086), and whether its head is
    /// still the one it was queued on.
    Dropped(String, bool),
}

impl CiWork {
    /// What a round ends with instead of a fix, unless its failed checks get no re-run.
    fn of_flakes(rerun: FlakeRerun) -> Option<Self> {
        match rerun {
            FlakeRerun::No => None,
            FlakeRerun::Reran(jobs) => Some(Self::Reran(jobs)),
            FlakeRerun::Waiting(note) => Some(Self::Waiting(note)),
            FlakeRerun::ForLog(what) => Some(Self::Waiting(format!("waiting for {what}"))),
            FlakeRerun::Person(why) => Some(Self::Person(why)),
        }
    }
}

const CHANGED_WHILE_WAITING: &str =
    "the failed checks changed while waiting for main's fix, and no CI fix is left for them";
const CI_COMMENT: &str = "The pull request's comments changed while the CI fix ran.";
const CI_UNUSED: &str = "This round used no CI fix.";

/// What a pull request task's model changed, staged for its commit.
struct Staged {
    changed: bool,
    markers: Vec<crate::worktree::Markers>,
    /// Files a merge resolution changed outside its conflicts, left out of the merge commit.
    outside: Vec<String>,
}

impl PullTask<'_> {
    async fn stage(
        self,
        wt: &Worktree,
        workspace: &Workspace,
        comments: Option<&CiComments>,
    ) -> Result<Staged> {
        let (changed, markers, outside) = match self {
            Self::Conflicts(merge) => {
                let (markers, outside) = wt.stage_resolution(merge).await?;
                (false, markers, outside)
            }
            Self::Ci(..) | Self::Fix(..) | Self::Reviews(..) => {
                let (changed, markers) = wt
                    .stage_pull_changes(workspace, |path| {
                        comments.is_some_and(|limits| {
                            limits.protects(path)
                                // A direct edit (shell or Codex) has no file-tool check.
                                // Restore a refused review edit before checking the rest.
                                || (matches!(self, Self::Reviews(..))
                                    && workspace.check_write(path).is_some())
                        })
                    })
                    .await?;
                (changed, markers, Vec::new())
            }
        };
        Ok(Staged {
            changed,
            markers,
            outside,
        })
    }

    /// The model's answers to the round's threads. A review round that `fixes_ci` too may
    /// change files for a failed test alone (#4940).
    fn answers(
        self,
        output: &str,
        changed: bool,
        refusals: &WriteRefusals,
        fixes_ci: bool,
    ) -> Result<Vec<ReviewAnswer>> {
        if matches!(self, Self::Ci(..)) && !changed {
            return Err(NoCiChange.into());
        }
        if matches!(self, Self::Fix(..)) && !changed {
            bail!("the model didn't change any files to fix the merge");
        }
        let Self::Reviews(threads, ..) = self else {
            return Ok(Vec::new());
        };
        let mut answers = reviews::answers(output, threads)?;
        let refused = refusals.records();
        for (answer, thread) in answers.iter_mut().zip(threads) {
            answer.refusal = refused.iter().find(|r| r.matches(&thread.path)).cloned();
        }
        // A comment on one file can require editing another. Attribute an unanchored refusal
        // only when it is the only one and one answer is left, never by reading the prose. A
        // fixed answer counts: its thread may have needed the refused edit too. Beside another
        // thread it doesn't show that it did, so it is marked only as the round's one thread.
        let other: Vec<_> = refused
            .into_iter()
            .filter(|r| !threads.iter().any(|t| r.matches(&t.path)))
            .collect();
        let mut unmarked = answers.iter_mut().filter(|a| a.refusal.is_none());
        match (other.as_slice(), unmarked.next(), unmarked.next()) {
            ([], ..) => {}
            ([refusal], Some(answer), None)
                if answer.answer != Decision::Fixed || threads.len() == 1 =>
            {
                answer.refusal = Some(refusal.clone());
            }
            // An unmarked decline could let the boss resolve the blocked thread.
            _ => {
                let files: Vec<_> = other
                    .iter()
                    .map(|r| {
                        let file = conflicts_named(std::slice::from_ref(&r.file));
                        format!("{file} {}", r.rule.round_reason())
                    })
                    .collect();
                let (needed, fix) = match other.len() {
                    1 => ("this edit", "it"),
                    _ => ("each edit", "them"),
                };
                bail!(
                    "Refused by policy: {}. The round can't tell which review thread needed \
                     {needed}. Fix {fix} by hand, then use Address review comments.",
                    files.join("; ")
                );
            }
        }
        for answer in &mut answers {
            if answer.refusal.is_some() && answer.answer == Decision::Fixed {
                answer.answer = Decision::Declined;
                answer.reply = "The workspace refused the edit.".to_owned();
            }
        }
        let fixed = answers.iter().any(|a| a.answer == Decision::Fixed);
        match (fixed, changed) {
            (true, false) => bail!("the model said it fixed review comments but changed no files"),
            // A policy decline is kept: the round discards the partial edits made beside it.
            (false, true) if !fixes_ci && answers.iter().all(|a| a.refusal.is_none()) => {
                bail!("the model changed files but fixed no review comment")
            }
            _ => Ok(answers),
        }
    }
}

pub(super) struct VerifiedPullTask {
    pub(super) tree: String,
    pub(super) details: String,
    ci_reason: Option<String>,
    pub(super) answers: Vec<ReviewAnswer>,
    /// The checks that passed on this worker: not one left to the pull request's CI.
    passed: Vec<String>,
    /// A merge resolution that needs a fix commit: `tree` is the merge commit's.
    unverified: Option<UnverifiedMerge>,
    /// The trailers that say which AI agent and model made the change (#1208).
    pub(super) ai: Vec<String>,
}

pub(super) struct CheckBaseline<'a> {
    pub(super) share: &'a Share,
    pub(super) start: Option<(&'a str, &'a Path)>,
    /// The commit check changed passed on before `start`'s was merged in
    /// ([`crate::changed_tests::Start::passed`]).
    pub(super) passed: Option<&'a str>,
    pub(super) defer_to_ci: bool,
    /// The step's work goes to a pull request whose CI runs the folder's tests
    /// ([`ci_runs_tests`]): check changed leaves a selection too large for this worker to that
    /// CI (see [`crate::changed_tests::choose`]).
    pub(super) pull_request_ci: bool,
    /// The step's or round's pull request's CI runs the folder's tests ([`ci_runs_tests`]).
    pub(super) tests_in_ci: bool,
    /// With `tests_in_ci`, leave a changed timeout or a claims build timeout to CI.
    /// A step's requester asks for it ([`crate::llm::LlmTask::timeouts_to_ci`]), and a
    /// review round does it (#3365, #3802).
    pub(super) timeouts_to_ci: bool,
    pub(super) comparisons: &'a mut CheckComparisons,
    /// In a CI fix's round: the checks of the tests CI's log names, and why they plainly fail
    /// because of the pull request's change (see [`plainly_caused`]). The round doesn't run
    /// those without its change.
    pub(super) caused: Option<(Vec<String>, String)>,
    /// The run without the change stops at a time limit from the check's recorded times on
    /// this worker (see [`baseline_limit`]), not the round's check timeout.
    pub(super) limit_from_history: bool,
    /// The commit message the step's change gets, for check `hooks`'s commit-msg hooks.
    pub(super) message: Option<&'a str>,
}

impl CheckBaseline<'_> {
    /// A second build can't tell us whether the change broke a test. Don't consult or
    /// populate the per-task comparison cache either: a later attempt may reach the tests.
    pub(super) fn needs_comparison(&self, result: &mut CheckResult) -> bool {
        if !result.claims_build_timeout() {
            return true;
        }
        result.timed_out_to_ci = self.defer_to_ci && self.tests_in_ci && self.timeouts_to_ci;
        false
    }

    pub(super) async fn compare(
        &mut self,
        worktrees_dir: &Path,
        name: &str,
        command: &str,
        timeout: Duration,
        checking: impl Fn(String),
    ) -> &CheckComparison {
        let key = (
            name.to_owned(),
            self.start.map(|(commit, _)| commit.to_owned()),
        );
        let entry = match self.comparisons.entry(key) {
            Entry::Occupied(entry) => return entry.into_mut(),
            Entry::Vacant(entry) => entry,
        };
        if let Some((_, why)) = self
            .caused
            .as_ref()
            .filter(|(names, _)| names.iter().any(|n| n == name))
        {
            return entry.insert(CheckComparison {
                fails_without_change: false,
                note: format!("{name} wasn't run without the change: {why}"),
            });
        }
        // On the starting commit nothing has changed, so it would choose no browser test and pass:
        // that says nothing about the ones that failed.
        if crate::e2e::changed_script(command).is_some() {
            return entry.insert(CheckComparison {
                fails_without_change: false,
                note: format!(
                    "could not check whether {name} fails without the change: it chooses its \
                     browser tests by what the change touches"
                ),
            });
        }
        let timeout = if self.limit_from_history {
            baseline_limit(worker_check_millis(name, command), timeout)
        } else {
            timeout
        };
        let checked = async {
            let (commit, prefix) = self.start.context("no Git starting commit")?;
            let comparison = format!("checking whether {name} fails without the change");
            checking(comparison.clone());
            let root = worktrees_dir.join(&self.share.name);
            let wt = Worktree::for_check(&self.share.path, &root, commit).await?;
            let dir = wt.path.join(prefix);
            let report = |state| match state {
                CheckProgress::Waiting(n) => checking(format!(
                    "{comparison}; {}",
                    crate::check_slots::waiting_text(n)
                )),
                CheckProgress::Held(why) => checking(format!("{comparison}; {why}")),
                _ => checking(comparison.clone()),
            };
            Ok::<_, anyhow::Error>(run_check_baseline(name, command, &dir, timeout, report).await)
        }
        .await;
        let (fails_without_change, note) = match checked {
            Ok(check) if check.passed => (
                false,
                format!("{name} passes on this worker without the change"),
            ),
            Ok(check) if self.limit_from_history && check.exit_code.is_none() => (
                false,
                format!(
                    "could not check whether {name} fails without the change: it didn't finish \
                     in {}, the limit its recorded times on this worker give",
                    crate::check_history::span(u64::try_from(timeout.as_millis()).unwrap_or(0))
                ),
            ),
            Ok(check) => {
                let ci = if self.defer_to_ci {
                    "; the pull request's CI checks it"
                } else {
                    ""
                };
                (
                    true,
                    format!(
                        "{name} fails on this worker without the change too: {}{ci}",
                        check.output
                    ),
                )
            }
            Err(error) => {
                let why = crate::redact::redact(&format!("{error:#}")).0;
                let why = crate::runs::one_line(&why);
                (
                    false,
                    format!("could not check whether {name} fails without the change: {why}"),
                )
            }
        };
        entry.insert(CheckComparison {
            fails_without_change,
            note,
        })
    }
}

pub(super) enum ReviewPoll {
    NoChange,
    NeedsPerson,
    Pushed(String),
    RefreshHead,
    RefreshThreads,
    Restart,
}

pub(super) enum ReviewHead {
    Current,
    /// Only clean merges of the base moved it, to this commit.
    BaseMerged(String),
    /// Something else moved it: the new head, and who wrote it.
    Moved(String),
}

/// The moved head `commit` and its author: the login or name the host reported, else the Git
/// author if the clone has the commit.
async fn moved_to(wt: &Worktree, commit: &str, reported: Option<&str>) -> ReviewHead {
    let short: String = commit.chars().take(7).collect();
    let author = match reported {
        Some(author) => Some(author.to_owned()),
        None => {
            let args = ["show", "-s", "--format=%an", commit, "--"];
            let local = crate::changed_tests::git(&wt.path, &args).await;
            local.ok().map(|author| crate::runs::one_line(&author))
        }
    };
    ReviewHead::Moved(match author {
        Some(author) => {
            let author = crate::redact::redact(&author).0;
            format!("`{short}` by {}", crate::outbound::code_span(&author, 0))
        }
        None => format!("`{short}`"),
    })
}

/// How often [`review_head`] reads a moved head: the branch can move again between a read and
/// the fetch after it (#3959).
const HEAD_READS: usize = 3;

/// Whether the branch's head is a clean merge of the base, or None if it isn't `next`.
/// Recreate each merge in the round's now obsolete worktree. Comparing a reviewed file
/// with the parents would accept a conflict resolved by choosing one side, and reject
/// a clean merge of edits to different lines.
async fn only_base_merged(
    wt: &mut Worktree,
    repo: &Repo,
    creds: &GithubCredentials,
    tip: &PullHead,
    next: &PullHead,
    base: &str,
) -> Result<Option<bool>> {
    let head = creds.fetch_pr_branch(repo, &tip.branch).await?;
    if head != next.commit {
        return Ok(None);
    }
    let fetched = creds.fetch_pr_branch(repo, base).await?;
    wt.is_plain_merge_on(&head, &tip.commit, &fetched)
        .await
        .map(Some)
}

/// What moved the head since `tip`. `current` is the pull request as last read, and `reread`
/// reads it again if the fetched branch disagrees.
pub(super) async fn review_head<F, Fut>(
    wt: &mut Worktree,
    repo: &Repo,
    creds: &GithubCredentials,
    tip: &PullHead,
    base: Option<&str>,
    mut current: crate::pulls::Status,
    reread: F,
) -> Result<ReviewHead>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<crate::pulls::Status>>,
{
    let mut reads = 1;
    loop {
        match current.state.as_str() {
            "OPEN" => {}
            "CLOSED" => bail!("the pull request closed while addressing comments"),
            "MERGED" => bail!("the pull request merged while addressing comments"),
            _ => bail!("couldn't confirm the pull request is still open while addressing comments"),
        }
        let next = current
            .head
            .as_ref()
            .context("the pull request's head is no longer available while addressing comments")?;
        if next == tip {
            return Ok(ReviewHead::Current);
        }
        let short: String = next.commit.chars().take(7).collect();
        let author = current.head_author.as_deref().unwrap_or("unknown account");
        let moved = format!(
            "head moved to `{short}` by {} while addressing comments",
            crate::outbound::code_span(author, 0)
        );
        let Some(base) = base.filter(|base| {
            current.base.as_deref() == Some(*base) && next.id == tip.id && next.branch == tip.branch
        }) else {
            return Ok(moved_to(wt, &next.commit, current.head_author.as_deref()).await);
        };
        match only_base_merged(wt, repo, creds, tip, next, base)
            .await
            .with_context(|| format!("{moved}; couldn't verify the merge of {base}"))?
        {
            Some(true) => return Ok(ReviewHead::BaseMerged(next.commit.clone())),
            Some(false) => {
                return Ok(moved_to(wt, &next.commit, current.head_author.as_deref()).await);
            }
            None if reads == HEAD_READS => {
                bail!("{moved}; the branch didn't match GitHub's reported head in {reads} reads")
            }
            None => {}
        }
        // GitHub can take a moment to report a push that a fetch already sees.
        tokio::time::sleep(retry_wait(1)).await;
        current = reread()
            .await
            .with_context(|| format!("{moved}; couldn't read the pull request again"))?;
        reads += 1;
    }
}

pub(super) fn pull_request_progress(opened: &Opened, note: &str) -> Progress {
    Progress::new(
        Phase::PullRequest,
        format!("pull request #{}: {note} ({})", opened.number, opened.url),
    )
}

/// A pull request step waiting for `waiting`, outside this agent: no model or check runs.
pub(super) fn pull_request_wait(opened: &Opened, note: &str, waiting: Waiting) -> Progress {
    Progress {
        waiting: Some(waiting),
        needs: (waiting == Waiting::Person).then(|| crate::protocol::PullNeeds::person(note)),
        ..pull_request_progress(opened, note)
    }
}

/// The wait after a maintenance round pushed `commit` (`what` it was): for its checks.
pub(super) fn pushed_wait(commit: &str, what: &str) -> String {
    let short: String = commit.chars().take(7).collect();
    format!("waiting for GitHub checks on `{short}` ({what})")
}

/// The pull request's new comments left a CI fix nothing to push: not a failure of its own
/// (#4047).
#[derive(Debug)]
struct CommentStop(String);

impl std::fmt::Display for CommentStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CommentStop {}

fn ci_continued(retry: &RetryRound) -> String {
    let action = if !matches!(retry.ci_instructions, CiInstructions::Changed) {
        "The checked update from main was pushed."
    } else if retry.comments.wait() {
        "The new comment asked to wait for main, so only the update from main was pushed."
    } else {
        "The model continued from the checked fix with the new comments and ran the checks again."
    };
    let left = if retry.updates.left {
        " The newest comments are left to the next round."
    } else {
        ""
    };
    let used = if retry.ci_comments_free() {
        CI_UNUSED
    } else {
        "This round counts toward the CI fix limits: an earlier one was already pushed for free."
    };
    format!("{CI_COMMENT} {action}{left} {used}")
}

pub(super) fn ci_push_note(named: &str, retry: &RetryRound) -> String {
    let mut note = format!("Fix CI: {named}");
    if retry.ci_comments_changed() {
        note += &format!(". {}", ci_continued(retry));
    }
    note
}

/// GitHub's merge wait `why` and its kind. A wait for checks names the head they run on
/// and, when a maintenance round here `pushed` that head, what the round was. Conflicts, a
/// branch behind its base and a rejected Azure DevOps branch policy need a person: the step
/// doesn't resolve them.
pub(super) fn merge_wait_on(
    why: &str,
    head: &str,
    pushed: Option<&(String, String)>,
) -> (String, Waiting) {
    let kind = match why {
        "merge conflicts to be resolved"
        | "the branch to be brought up to date"
        | crate::pulls::POLICY_REJECTED_WAIT => Waiting::Person,
        _ => Waiting::Github,
    };
    if !why.contains("checks") {
        return (why.to_owned(), kind);
    }
    let short: String = head.chars().take(7).collect();
    let why = match pushed.filter(|(commit, _)| commit == head) {
        Some((_, what)) => format!("{why} on `{short}` ({what})"),
        None => format!("{why} on `{short}`"),
    };
    (why, kind)
}

pub(super) fn pull_work_basis(
    original: &str,
    head: &str,
    pushed: Option<&str>,
    merger: Option<&str>,
) -> String {
    let mut basis = format!("Based on commit `{head}`.");
    if let Some(commit) = pushed {
        basis += &format!(" Pushed commit `{commit}`.");
    }
    if head != original || pushed.is_some() {
        basis += &format!(
            concat!(
                " The signed work is the earlier commit `{}`. Later commits came after the ",
                "sign-offs and are not covered by them. {}"
            ),
            original,
            reviews::who_merges(merger)
        );
    }
    basis
}

/// A pull request round's failure when its model ended without finishing.
const MODEL_UNFINISHED: &str = "the model didn't finish";

/// A merge or its resolution changed files other than the conflicts, which a conflict
/// round may not change.
#[derive(Debug)]
struct OutsideConflicts {
    /// The model's resolution, not the merge itself, changed them.
    resolution: bool,
    files: Vec<String>,
}

impl std::fmt::Display for OutsideConflicts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = if self.resolution {
            "the merge resolution"
        } else {
            "the merge"
        };
        write!(
            f,
            "{what} changed files other than the conflicts: {}",
            conflicts_named(&self.files)
        )
    }
}

impl std::error::Error for OutsideConflicts {}

/// The future `make` makes, made and kept on the heap. In a debug build, a future made in an
/// async function itself takes its whole size in that function's stack frame, which is on the
/// stack whenever the function is polled: a round's merge before its push, deep in the round,
/// would overflow a test thread's stack resolving its conflicts (#1532, #2973). So is each
/// future from a step's task down to its CI fix's model and checks, or every one of them would
/// hold all those below it.
pub(super) fn on_heap<F: Future>(make: impl FnOnce() -> F) -> std::pin::Pin<Box<F>> {
    Box::pin(make())
}

/// Git's merge of `fetched`, the base's fetched commit, into `wt`'s head, with the claims both
/// sides only added moved to a file of their own, named for the step's `original` commit and
/// pull request `number` ([`Worktree::settle_claims`]): none when the head has it already. A
/// conflict round merges so, and a round whose base conflicts right before its push (#2973).
async fn merge_settling_claims(
    wt: &Worktree,
    fetched: &str,
    original: &str,
    number: u64,
) -> Result<Option<(PendingMerge, Option<crate::pulls::claims::MovedClaims>)>> {
    let Some(mut merge) = wt.merge_base(fetched).await? else {
        return Ok(None);
    };
    let message = wt.commit_message(original).await.unwrap_or_default();
    let stem = crate::pulls::claims::file_stem(&message, number);
    let moved = wt.settle_claims(&mut merge, fetched, &stem).await?;
    Ok(Some((merge, moved)))
}

/// The tree of `merge`, Git's merge with no conflicts left for the model (none, or only those
/// [`Worktree::settle_claims`] settled), staged in `wt`: an error when it adds conflict markers
/// or changes files other than the conflicts ([`OutsideConflicts`]).
async fn settled_tree(wt: &Worktree, merge: &PendingMerge) -> Result<String> {
    let (markers, outside) = wt.stage_resolution(merge).await?;
    if !markers.is_empty() {
        bail!("the merge adds conflict markers");
    }
    if !outside.is_empty() {
        return Err(OutsideConflicts {
            resolution: false,
            files: outside,
        }
        .into());
    }
    wt.resolution_tree().await
}

/// Why a conflict round left its conflicts to a person, as a sentence, redacted and cut, and
/// whether another round can help: it can when the model failed or the machine stopped it.
fn conflict_round_why(error: &anyhow::Error, model_failed: bool) -> (String, bool) {
    if let Some(outside) = error.downcast_ref::<OutsideConflicts>() {
        let who = if outside.resolution {
            "The model's resolution"
        } else {
            "The merge"
        };
        let named = crate::plan::cut_text(&conflicts_named(&outside.files), 300);
        let why = format!("{who} also changed {named}, which a conflict round may not change.");
        return (crate::redact::redact(&why).0, false);
    }
    let reason = crate::redact::redact(&format!("{error:#}")).0;
    let reason = crate::plan::cut_text(&crate::runs::one_line(&reason), 300);
    let reason = reason.trim_end_matches('.');
    let stopped = stopped_here(error);
    let why = if model_failed && !stopped {
        format!("The round gave up because the model didn't finish: {reason}.")
    } else {
        format!("The round gave up because {reason}.")
    };
    (why, stopped || model_failed)
}

/// The folder's check `name` that formats or lints Rust code and runs no tests: it is named
/// `fmt` or `clippy`, or each part of its `command` runs `cargo fmt` or `cargo clippy`.
fn lints_only(name: &str, command: &str) -> bool {
    matches!(name, "fmt" | "clippy")
        || command.split("&&").all(|part| {
            let mut words = part.split_whitespace();
            words.next() == Some("cargo")
                && matches!(
                    words.find(|word| !word.starts_with('+')),
                    Some("fmt" | "clippy")
                )
        })
}

/// The checks a merge round (a conflict round, and the fix commit after its merge) runs, and
/// those it leaves to the pull request's CI (issue #1319). When its checks include the
/// folder's lint checks ([`lints_only`]), it runs only those, the built-in checks that run
/// no tests and the folder's pull request checks, which every round runs, and pushes once
/// they accept the merge: CI judges the rest, as it judges a CI fix (#1301). It never runs
/// `changed`: a merge's changes are its base's.
fn merge_round_checks(names: Vec<String>, share: &Share) -> (Vec<String>, Vec<String>) {
    let lints = |name: &str| {
        share
            .checks
            .get(name)
            .is_some_and(|command| lints_only(name, command))
    };
    let linted = names.iter().any(|name| lints(name));
    names.into_iter().partition(|name| {
        name != crate::spec::CHANGED
            && (!linted
                || lints(name)
                || crate::spec::is_built_in(name)
                || share.pull_request_checks.contains(name))
    })
}

/// What a merge round's model is told of its checks when it leaves some to the pull request's
/// CI (see [`merge_round_checks`]): not to run the tests itself.
fn merge_round_note(run: &[String], left: &[String]) -> Option<String> {
    if left.is_empty() {
        return None;
    }
    let checked = if run.is_empty() {
        "The worker runs no checks on the merge".to_owned()
    } else {
        format!(
            "After you finish, the worker checks the merge with {}",
            conflicts_named(run)
        )
    };
    Some(format!(
        "{checked}, and the pull request's CI runs the tests. Don't build or run the tests \
         yourself, and don't try other toolchains or other ways to run them."
    ))
}

/// The checks an update round runs on a clean merge of the base (#2849), and those it leaves
/// to the pull request's CI: it runs the step's own verify checks, as its signed work ran
/// them, but the dependency update and the base's hooks, which no round runs; check `changed`
/// runs the pull request's own tests since the base. It leaves to
/// that CI each that runs the folder's whole test suite ([`whole_suite`]) when that CI runs
/// the folder's tests (`ci_tests`, see [`ci_runs_tests`]), each it can't run without full
/// access or whose command the folder no longer has, and the folder's pull request checks
/// the step didn't run: CI runs on the merge it pushes.
fn update_round_checks(
    signed: &Evidence,
    share: &Share,
    access: Access,
    ci_tests: bool,
) -> (Vec<String>, Vec<String>) {
    let mut run: Vec<String> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    let skipped = |name: &str| name == crate::spec::HOOKS || name == crate::spec::DEPS;
    for name in signed.checks.iter().map(|check| check.name.as_str()) {
        if skipped(name) || run.iter().chain(&left).any(|n| n == name) {
            continue;
        }
        let runs = if name == crate::spec::CHANGED {
            crate::shares::changed_refusal(access).is_none()
        } else {
            crate::spec::is_built_in(name)
                || access >= Access::Full
                    && share
                        .checks
                        .get(name)
                        .is_some_and(|command| !ci_tests || !whole_suite(name, command))
        };
        if runs {
            run.push(name.to_owned());
        } else {
            left.push(name.to_owned());
        }
    }
    for name in &share.pull_request_checks {
        if !skipped(name) && !run.iter().chain(&left).any(|n| n == name) {
            left.push(name.clone());
        }
    }
    (run, left)
}

/// The checks a round runs: the signed work's checks plus the folder's pull request
/// checks, each once. Without pull request checks, a CI fix also runs the folder's checks
/// named like its `failed` CI checks, when the requester may run them. A CI fix leaves the
/// checks in `ci` to the pull request's CI, which runs them on its push: they come second in
/// the answer. It runs the tests its logs name instead (see [`failing_tests_check`]). It never
/// runs `hooks`: a round has no commit on the base branch to take the hooks from, as the round's
/// worktree starts from the pull request's head, which has the step's change.
fn pull_round_checks(
    signed: &Evidence,
    share: &Share,
    access: Access,
    failed: &[&str],
    ci: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut names: Vec<String> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        if name == crate::spec::HOOKS {
            return;
        }
        if !failed.is_empty() && ci.iter().any(|c| c == name) {
            if !left.iter().any(|n| n == name) {
                left.push(name.to_owned());
            }
        } else if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    };
    for check in &signed.checks {
        add(&check.name);
    }
    if share.pull_request_checks.is_empty() {
        if access >= Access::Full {
            for name in failed
                .iter()
                .filter_map(|name| folder_check_for(share, name))
            {
                add(name);
            }
        }
    } else {
        for name in &share.pull_request_checks {
            add(name);
        }
    }
    (names, left)
}

/// The folder's check named like failed CI check `failed`. GitHub can name an Actions check
/// `workflow / job`.
fn folder_check_for<'s>(share: &'s Share, failed: &str) -> Option<&'s str> {
    let job = failed.rsplit_once(" / ").map_or(failed, |(_, job)| job);
    [failed, job]
        .into_iter()
        .find_map(|name| share.checks.get_key_value(name))
        .map(|(name, _)| name.as_str())
}

/// The checks a CI fix's round leaves to the pull request's CI, and why: the folder's CI
/// checks; where that CI runs the checks (`in_ci`: the failed checks' logs, one for each of
/// `checks`), those that run the folder's whole test suite ([`whole_suite`]), and the folder's
/// check named like each failed check whose log names failing tests the round runs by name
/// instead ([`failing_tests_check`], #2246); each of the folder's checks that timed out on
/// this machine in the round's earlier tries (`timed_out`, #2246); and each folder's check
/// named like one of the failed `checks` when CI ran it in less time than this worker's
/// recorded time for it (`worker_millis`, by check name and command, see
/// [`worker_check_millis`]). CI's run on the round's push then verifies the fix, and the round
/// runs the failing tests CI's log names instead.
fn round_ci_checks(
    share: &Share,
    checks: &[&FailedCheck],
    in_ci: Option<&[&str]>,
    timed_out: &[String],
    worker_millis: impl Fn(&str, &str) -> Option<u64>,
) -> (Vec<String>, Option<String>) {
    let mut ci = share.ci_checks.clone();
    let mut why = Vec::new();
    if let Some(logs) = in_ci {
        // A failed job whose own log names no test the round can run by name, such as a lint
        // job's: the round runs the folder's check named like it, unless it runs the suite.
        let runs_by_name = |log: &&str| failing_tests_check(log, share, true).is_some();
        let by_name = logs.iter().any(runs_by_name);
        let named = checks
            .iter()
            .zip(logs)
            .filter(|(_, log)| runs_by_name(log))
            .filter_map(|(check, _)| folder_check_for(share, &check.name));
        let suites = share
            .checks
            .iter()
            .filter(|(name, command)| whole_suite(name, command))
            .map(|(name, _)| name.as_str());
        let mut left = false;
        for name in named.chain(suites) {
            if !ci.iter().any(|c| c == name) {
                ci.push(name.to_owned());
                left = true;
            }
        }
        if left {
            why.push(if by_name {
                "the pull request's CI runs the checks: the round runs the failing tests CI \
                 named instead of the whole suite"
                    .to_owned()
            } else {
                "the pull request's CI runs the checks: the round doesn't run the whole suite"
                    .to_owned()
            });
        }
    }
    for name in timed_out {
        if share.checks.contains_key(name) && !ci.iter().any(|c| c == name) {
            ci.push(name.clone());
            why.push(format!(
                "{} timed out on this worker in the round's last try",
                conflicts_named(std::slice::from_ref(name))
            ));
        }
    }
    for check in checks {
        if let Some(name) = folder_check_for(share, &check.name)
            && !ci.iter().any(|c| c == name)
            && let Some(ci_millis) = check.millis
            && let Some(worker) = worker_millis(name, &share.checks[name])
            && ci_millis < worker
        {
            ci.push(name.to_owned());
            why.push(format!(
                "CI ran `{name}` in {}; this worker usually takes {}",
                crate::check_history::span(ci_millis),
                crate::check_history::span(worker),
            ));
        }
    }
    (ci, (!why.is_empty()).then(|| why.join("; ")))
}

/// Whether the folder's check `name`, running `command`, runs its whole test suite: its `test`
/// check, its claims gate's check, which runs every test to match the claims, or a check that
/// runs `cargo test` or `cargo nextest run` with options only.
fn whole_suite(name: &str, command: &str) -> bool {
    name == "test"
        || name == crate::pulls::CLAIMS_CHECK
        || crate::checks_mcp::runs_whole_suite(command)
}

/// Whether the pull request's CI runs the folder's tests, for work in `dir` whose plan left
/// `left_to_ci` to that CI: the plan left it a check that runs the whole suite
/// ([`whole_suite`]), the repository's plan conventions say `checks: ci`
/// ([`crate::pulls::checks_run_in_ci`]), or the folder's CI checks include one that runs its
/// whole suite. Leaving it only other checks, such as `fmt`, is no such reason.
pub(super) fn ci_runs_tests(share: &Share, dir: &Path, left_to_ci: &[String]) -> bool {
    left_to_ci
        .iter()
        .any(|name| whole_suite(name, share.checks.get(name).map_or("", String::as_str)))
        || crate::pulls::checks_run_in_ci(dir, &[])
        || share.ci_checks.iter().any(|name| {
            share
                .checks
                .get(name)
                .is_some_and(|command| whole_suite(name, command))
        })
}

/// The checks a CI fix of the claims runs (#2246), of those its round would run (`names`) and
/// leave to the pull request's CI (`left`): the built-in checks, which run no folder command,
/// and check `changed`, which runs the tests the fix adds, when the requester's `access` lets
/// it run the folder's tests ([`crate::shares::changed_refusal`]). It leaves the folder's
/// checks to CI. Besides them it runs the claims gate against the tests CI ran (see
/// [`crate::pulls::claims::check`]).
fn claims_fix_checks(
    names: Vec<String>,
    mut left: Vec<String>,
    access: Access,
) -> (Vec<String>, Vec<String>) {
    let changed = crate::shares::changed_refusal(access).is_none();
    let (mut run, folder): (Vec<String>, Vec<String>) = names
        .into_iter()
        .filter(|name| changed || name != crate::spec::CHANGED)
        .partition(|name| crate::spec::is_built_in(name));
    for name in folder {
        if !left.contains(&name) {
            left.push(name);
        }
    }
    if changed && !run.iter().any(|name| name == crate::spec::CHANGED) {
        run.push(crate::spec::CHANGED.to_owned());
    }
    (run, left)
}

/// What a CI fix of the claims says of the checks it leaves to CI (see [`ci_verifies_note`]).
const CLAIMS_FIX_LEAVES: &str =
    "a fix of the claims runs the claims gate against the tests CI ran instead";

/// Notes in `timed_out` each of the folder's checks (`share`'s) of `results` that runs its
/// whole test suite ([`whole_suite`]) and timed out on this machine: the CI fix's later tries
/// leave it to the pull request's CI (#2246). Another check that timed out is tried again.
fn note_timeouts(timed_out: &mut Vec<String>, results: &[CheckResult], share: &Share) {
    for result in results {
        let stopped = result.timed_out();
        let suite = share
            .checks
            .get(&result.name)
            .is_some_and(|command| whole_suite(&result.name, command));
        if stopped && suite && !timed_out.contains(&result.name) {
            timed_out.push(result.name.clone());
        }
    }
}

fn stopped_check(result: &CheckResult) -> Option<(&CheckResult, String)> {
    result.stop_reason().map(|why| (result, why))
}

/// This machine's recorded time for check `name` running `command` (see
/// [`crate::check_slots::CheckSlots::history`]).
fn worker_check_millis(name: &str, command: &str) -> Option<u64> {
    crate::check_slots::CheckSlots::for_user()
        .ok()?
        .history(name, command)
        .typical_millis()
}

/// What a CI fix's round says about the checks it left to CI (see [`round_ci_checks`]).
fn ci_verifies_note(left: &[String], faster: Option<&str>) -> Option<String> {
    if left.is_empty() {
        return None;
    }
    let mut note = format!(
        "CI verifies the fix: it runs {} on the new head, which this round left to it",
        conflicts_named(left)
    );
    if let Some(faster) = faster {
        note += &format!(" ({faster})");
    }
    Some(note + ".")
}

/// What a merge round says about the checks it left to the pull request's CI (see
/// [`merge_round_checks`]).
fn merge_verifies_note(left: &[String]) -> Option<String> {
    (!left.is_empty()).then(|| {
        format!(
            "CI verifies the merge: this round left {} to the pull request's CI, which runs \
             the tests on the new head.",
            conflicts_named(left)
        )
    })
}

/// What a merge round says about the checks `run` it ran on the merge, with their `results`:
/// a check changed that left its tests to the pull request's CI checked nothing, and moves to
/// `left`; one that ran no test, or only those of what the merge changed, says so.
fn merge_checked_note(
    run: &[String],
    results: &mut Vec<CheckResult>,
    left: &mut Vec<String>,
) -> String {
    let unrun = changed_left_to_ci(results, left).map(|left| left.why);
    let checked: Vec<String> = run
        .iter()
        .filter(|name| unrun.is_none() || *name != crate::spec::CHANGED)
        .cloned()
        .collect();
    let mut note = if checked.is_empty() {
        "No check ran on the merge on this worker.".to_owned()
    } else {
        format!(
            "Checked the merge on this worker with {}.",
            conflicts_named(&checked)
        )
    };
    let after_merge = crate::changed_tests::after_merge_note(results);
    for more in [unrun, after_merge].into_iter().flatten() {
        note += &format!(" {more}");
    }
    note
}

/// The commit status of a merge of `base` that needed a fix commit, whose round's checks
/// `passed`.
fn fixed_merge_status(base: &str, passed: &[String]) -> String {
    if passed.is_empty() {
        return format!("Merged {base} with a fix commit");
    }
    format!(
        "Merged {base}; {} passed after a fix commit",
        passed.join(", ")
    )
}

/// Whether check changed passed on the tree of `commit` (`passed_trees`) with the whole change
/// that merging `base` into it keeps. A round's own checks select from what it changed since
/// the pull request's head: such a pass says nothing of the Rust files the pull request changed
/// before, whose tests the merge can break too.
async fn passed_on_change(
    dir: &Path,
    passed_trees: &[PassedTree],
    commit: &str,
    base: &str,
) -> bool {
    use crate::changed_tests::git;
    let tree = format!("{commit}^{{tree}}");
    let (Ok(tree), Ok(fork)) = (
        git(dir, &["rev-parse", "--verify", &tree]).await,
        git(dir, &["merge-base", commit, base]).await,
    ) else {
        return false;
    };
    for passed in passed_trees.iter().filter(|p| p.tree == tree.trim()) {
        let earlier = [
            "diff",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            fork.trim(),
            &passed.from,
            "--",
            ":/*.rs",
        ];
        if git(dir, &earlier).await.is_ok_and(|files| files.is_empty()) {
            return true;
        }
    }
    false
}

/// How long a CI fix's round lets a check run without its change: twice the check's
/// recorded time on this worker, at least [`BASELINE_MIN`], at most the round's `timeout`.
fn baseline_limit(typical: Option<u64>, timeout: Duration) -> Duration {
    typical.map_or(timeout, |millis| {
        Duration::from_millis(millis.saturating_mul(2))
            .max(BASELINE_MIN)
            .min(timeout)
    })
}

const BASELINE_MIN: Duration = Duration::from_secs(5 * 60);

/// Why CI's failing tests plainly fail because of the pull request's change, if they do:
/// CI's `log` names a symbol the change's `added` lines declare, or every failing test it
/// names is in a file the change adds or changes (`files`; Rust tests by their function in
/// one of those files' `sources`). A CI fix's round then doesn't check whether they fail
/// without its fix.
fn plainly_caused(log: &str, files: &[String], added: &str, sources: &[String]) -> Option<String> {
    let failing = failing_tests(log);
    if failing.cargo.is_empty() && failing.node.is_empty() {
        return None;
    }
    let words: HashSet<&str> = log
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        .collect();
    let mut named: Vec<String> = declared_symbols(added)
        .into_iter()
        .filter(|symbol| symbol.len() >= 6 && words.contains(symbol.as_str()))
        .collect();
    if !named.is_empty() {
        named.sort();
        named.truncate(5);
        return Some(format!(
            "CI's log names {}, which the pull request adds",
            conflicts_named(&named)
        ));
    }
    let defined: HashSet<String> = sources.iter().flat_map(|s| declared_symbols(s)).collect();
    let in_change = failing.node.iter().all(|file| files.contains(file))
        && failing.cargo.iter().all(|test| {
            let function = test.rsplit("::").next().unwrap_or(test);
            defined.contains(function)
        });
    in_change.then(|| "the failing tests are in files the pull request adds or changes".into())
}

/// The names `text` declares: each word after `fn`, `function`, `struct`, `enum`, `trait`,
/// `type`, `class`, `const`, `static`, `mod` or `def`.
fn declared_symbols(text: &str) -> HashSet<String> {
    const DECLARE: [&str; 11] = [
        "fn", "function", "struct", "enum", "trait", "type", "class", "const", "static", "mod",
        "def",
    ];
    let mut symbols = HashSet::new();
    for line in text.lines() {
        let words: Vec<&str> = line
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
            .filter(|word| !word.is_empty())
            .collect();
        for pair in words.windows(2) {
            if DECLARE.contains(&pair[0])
                && pair[1]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
            {
                symbols.insert(pair[1].to_owned());
            }
        }
    }
    symbols
}

/// The name a CI fix gives the run of the tests CI's log says failed: a name
/// [`crate::profile::validate_name`] takes, as the checks tool serves only such names (#3052).
const FAILING_TESTS: &str = "failing-tests";

/// Give each batch a name neither the folder nor the round has (#3052).
fn failing_tests_names(share: &Share, names: &[String], count: usize) -> Vec<String> {
    let taken = |name: &str| share.checks.contains_key(name) || names.iter().any(|n| n == name);
    std::iter::once(FAILING_TESTS.to_owned())
        .chain((2..).map(|n| format!("{FAILING_TESTS}-{n}")))
        .filter(|name| !taken(name))
        .take(count)
        .collect()
}

/// The tests a CI log says failed: Rust tests (from cargo's `test <name> ... FAILED` and the
/// claims check's `TEST FAILED <id>`) and Node test files (`not ok N - <file>`, `✖ <file>`).
#[derive(Debug, Default, PartialEq, Eq)]
struct FailingTests {
    cargo: Vec<String>,
    node: Vec<String>,
}

/// At most this many failing tests of each kind run in a CI fix's round.
const MAX_FAILING_TESTS: usize = 30;

/// At most this many review threads no round acts on are listed on a step's card (#1213).
pub(super) const MAX_HELD_LISTED: usize = 20;

fn failing_tests(log: &str) -> FailingTests {
    fn add(list: &mut Vec<String>, name: &str) {
        if list.len() < MAX_FAILING_TESTS && !list.iter().any(|n| n == name) {
            list.push(name.to_owned());
        }
    }
    let node_file = |file: &str| {
        [".js", ".cjs", ".mjs", ".ts"]
            .iter()
            .any(|ext| file.ends_with(ext))
            && !file.starts_with(['-', '/'])
            && !file.split('/').any(|part| part == "..")
            && file
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_./-".contains(c))
    };
    let mut found = FailingTests::default();
    for line in log.lines() {
        let line = strip_ansi(line);
        let words: Vec<&str> = line.split_whitespace().collect();
        for (i, word) in words.iter().enumerate() {
            let next = |n: usize| words.get(i + n).copied().unwrap_or("");
            match *word {
                "test" if next(2) == "..." && next(3) == "FAILED" && rust_test_name(next(1)) => {
                    add(&mut found.cargo, next(1));
                }
                // The claims check names a test by its target, then its path.
                "TEST" if next(1) == "FAILED" && rust_test_name(next(2)) => {
                    let id = next(2);
                    add(&mut found.cargo, id.rsplit("::").next().unwrap_or(id));
                }
                "not" if next(1) == "ok" && next(3) == "-" && node_file(next(4)) => {
                    add(&mut found.node, next(4));
                }
                "✖" if node_file(next(1)) => add(&mut found.node, next(1)),
                _ => {}
            }
        }
    }
    found
}

/// The tests `log` says failed that a review round fixes, and runs by name (#4940).
pub(super) fn review_failures(log: &str) -> Vec<String> {
    let FailingTests { cargo, node } = failing_tests(&with_named_failures(log));
    cargo.into_iter().chain(node).collect()
}

/// `log` with a line of [`failing_tests`]'s own for each test [`ci_failed_test_names`] finds in
/// it, such as one nextest reports, so that a round runs those by name too.
fn with_named_failures(log: &str) -> String {
    let mut text = log.to_owned();
    for name in ci_failed_test_names(log) {
        text += &if name.contains('/') {
            format!("\nnot ok 1 - {name}")
        } else {
            format!("\ntest {name} ... FAILED")
        };
    }
    text
}

/// Which of the failed `tests` still fail, by `results` of the `commands` that ran them by
/// name. A command that timed out counts for each test it ran, as does a Node one whose
/// failures don't all name a file it ran. An error for any failure that isn't one of a test CI
/// named, such as a build error or another test that cargo's filter ran too: nothing says then
/// that only those tests are broken.
fn still_failing(
    tests: &[String],
    commands: &[String],
    results: &[CheckResult],
) -> Result<Vec<String>> {
    let mut failing: Vec<String> = Vec::new();
    for (result, command) in results.iter().zip(commands).filter(|(r, _)| !r.passed) {
        let ran = |test: &&String| command.split_whitespace().any(|word| word == test.as_str());
        if result.stop_reason().is_some() {
            failing.extend(tests.iter().filter(ran).cloned());
            continue;
        }
        if command.starts_with("node --test") {
            let named = review_failures(&result.output);
            let is = |test: &str, name: &str| test == name || test.ends_with(&format!("/{name}"));
            let files: Vec<&String> = tests.iter().filter(ran).collect();
            let all = named.is_empty()
                || !named
                    .iter()
                    .all(|name| files.iter().any(|file| is(file, name)));
            let fails = |file: &&String| all || named.iter().any(|name| is(file, name));
            failing.extend(files.into_iter().filter(fails).cloned());
            continue;
        }
        let named = match cargo_test_failures(&result.output) {
            Some(named) => named,
            // It counts failures that it doesn't all name.
            None if result.output.contains("test result: FAILED.") => Vec::new(),
            None => review_failures(&result.output),
        };
        if named.is_empty() {
            bail!(
                "the output doesn't say which tests failed: {}",
                failed_checks(std::slice::from_ref(result), false)
            );
        }
        let mut others = Vec::new();
        for name in named {
            if let Some(test) = tests.iter().find(|test| names_test(test, &name)) {
                failing.push(test.clone());
            } else if runs_test(command, &name) {
                failing.push(name);
            } else {
                others.push(name);
            }
        }
        if !others.is_empty() {
            bail!(
                "tests that CI didn't name fail too: {}",
                conflicts_named(&others)
            );
        }
    }
    let mut left: Vec<String> = Vec::new();
    for test in failing {
        if !left.contains(&test) {
            left.push(test);
        }
    }
    Ok(left)
}

/// Whether `asked`, a failed test as CI's log names it, which may be by its function alone, is
/// the Rust test `name`.
fn names_test(asked: &str, name: &str) -> bool {
    asked == name || (!asked.contains("::") && name.ends_with(&format!("::{asked}")))
}

/// Whether the cargo `command` of a batch of failed tests asks for the test `name`.
fn runs_test(command: &str, name: &str) -> bool {
    let asked = command.split_once(" -- ").map_or("", |(_, asked)| asked);
    asked
        .split_whitespace()
        .any(|asked| names_test(asked, name))
}

/// The output of a cargo `command` of failed `tests` that said `said` before it `timed_out`,
/// when another test failed in it: that test's failure, which [`still_failing`] then reads.
/// None when only tests CI named failed by then.
fn failed_before_timeout(
    tests: &[String],
    command: &str,
    said: &str,
    timed_out: &str,
) -> Option<String> {
    if command.starts_with("node --test") {
        return None;
    }
    let mut others = String::new();
    for line in said.lines().map(strip_ansi) {
        let Some((name, outcome)) = line
            .trim()
            .strip_prefix("test ")
            .and_then(|rest| rest.split_once(" ... "))
        else {
            continue;
        };
        let name = name.strip_suffix(" - should panic").unwrap_or(name);
        if outcome.starts_with("FAILED")
            && !tests.iter().any(|test| names_test(test, name))
            && !runs_test(command, name)
        {
            others += &format!("test {name} ... FAILED\n");
        }
    }
    (!others.is_empty()).then(|| crate::redact::redact(&format!("{others}{timed_out}")).0)
}

/// What a review round's report says of the tests that still fail where it pushed (#4940).
pub(super) fn left_failing_note(tests: &[String]) -> String {
    let (verb, them) = if tests.len() == 1 {
        ("fails", "it")
    } else {
        ("fail", "them")
    };
    format!(
        "{} still {verb}: a CI fix of {them} comes before another review round",
        conflicts_named(tests)
    )
}

/// The tests CI's `log` says failed, as the checks tool takes them: Rust tests by their full
/// names, from cargo test's `test NAME ... FAILED` and nextest's status lines
/// (`FAIL [   0.004s] crate NAME`), and Node.js test files, from node --test's
/// `not ok N - FILE`, `✖ FILE` and `test at FILE:LINE:COLUMN` (a path from CI's checkout as
/// each path under a `tests/` in it). They come from CI: [`failed_tests_guidance`] keeps only
/// those the tool would run.
fn ci_failed_test_names(log: &str) -> Vec<String> {
    let node_file = |file: &str| file.ends_with(".test.cjs") || file.ends_with(".test.mjs");
    // A path in CI's checkout, from where each `tests/` in it starts.
    let under_tests = |path: &str| -> Vec<String> {
        let path = path.replace('\\', "/");
        let mut found: Vec<String> = path
            .match_indices("/tests/")
            .map(|(at, _)| path[at + 1..].to_owned())
            .collect();
        if path.starts_with("tests/") {
            found.insert(0, path);
        }
        found
    };
    let mut found: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if !found.contains(&name) {
            found.push(name);
        }
    };
    for line in log.lines() {
        let line = strip_ansi(line);
        let words: Vec<&str> = line.split_whitespace().collect();
        for (i, word) in words.iter().enumerate() {
            let next = |n: usize| words.get(i + n).copied().unwrap_or("");
            match *word {
                "test" if next(2) == "..." && next(3) == "FAILED" => add(next(1).to_owned()),
                "test" if next(1) == "at" => {
                    // FILE:LINE:COLUMN
                    let mut parts = next(2).rsplitn(3, ':');
                    let (column, row, file) = (parts.next(), parts.next(), parts.next());
                    let numbers = [column, row]
                        .iter()
                        .all(|n| n.is_some_and(|n| n.parse::<u32>().is_ok()));
                    if let Some(file) = file.filter(|file| numbers && node_file(file)) {
                        under_tests(file).into_iter().for_each(&mut add);
                    }
                }
                "not" if next(1) == "ok" && next(3) == "-" && node_file(next(4)) => {
                    under_tests(next(4)).into_iter().for_each(&mut add);
                }
                "✖" if node_file(next(1)) => under_tests(next(1)).into_iter().for_each(&mut add),
                status
                    if nextest_failed(status)
                        && next(1).starts_with('[')
                        && (next(1).ends_with("s]") || next(2).ends_with("s]")) =>
                {
                    if let Some(name) = words.last() {
                        add((*name).to_owned());
                    }
                }
                _ => {}
            }
        }
    }
    found
}

/// What a CI fix's model is told of the tests CI's `log` says failed
/// ([`ci_failed_test_names`]): those its checks tool runs, with what it `offers`, in the
/// worktree `dir` ([`crate::checks_mcp::runs_named`]), the first as many as one call runs, by
/// name, to run through the tool outside its sandbox, which blocks loopback (#1768). None when
/// the tool runs none of them.
fn failed_tests_guidance(
    log: &str,
    dir: &Path,
    offers: &crate::checks_mcp::Offers,
) -> Option<String> {
    use crate::checks_mcp::{MAX_TESTS, TOOL, runs_named};

    let names: Vec<String> = ci_failed_test_names(log)
        .into_iter()
        .filter(|name| runs_named(dir, offers, name))
        .collect();
    if names.is_empty() {
        return None;
    }
    let listed = names.len().min(MAX_TESTS);
    let more = if names.len() > listed {
        format!(" (the first {listed} of {})", names.len())
    } else {
        String::new()
    };
    Some(format!(
        "CI's log names these failed tests{more}: {}. Run them through the `{TOOL}` tool, \
         giving their names as its tests (at most {MAX_TESTS} a call): it runs them outside your \
         sandbox, which blocks loopback and other network access, as CI ran them.",
        conflicts_named(&names[..listed])
    ))
}

/// A CI fix's check `guidance`, with what its model is told of the tests CI's `log` says
/// failed that its checks tool runs ([`failed_tests_guidance`]).
fn ci_fix_guidance(
    guidance: &str,
    log: &str,
    dir: &Path,
    offers: &crate::checks_mcp::Offers,
) -> String {
    match failed_tests_guidance(log, dir, offers) {
        Some(tests) => format!("{guidance}\n{tests}"),
        None => guidance.to_owned(),
    }
}

fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Whether `name` is a plain Rust test path, such as `shares::tests::keeps_ci_checks`.
fn rust_test_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(':')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

/// A Rust test path's function: `keeps_ci_checks` of `shares::tests::keeps_ci_checks`.
fn test_function(test: &str) -> &str {
    test.rsplit("::").next().unwrap_or(test)
}

/// The tests a `cargo test` check's `output` (its end, as a check keeps it) says failed, when
/// it accounts for every failure it reports: the `failures:` lists name as many tests as its
/// `test result: FAILED. … N failed` lines count, and cargo's closing error (`test failed, to
/// rerun pass …` or `N targets failed:`) counts as many failed targets as those lines. None
/// for any other output, such as a build error or one cut before a target's failures.
fn cargo_test_failures(output: &str) -> Option<Vec<String>> {
    let mut names: Vec<String> = Vec::new();
    let mut counted = 0;
    let mut failed_results = 0;
    let mut rerun_errors = 0;
    let mut targets_failed = None;
    let mut listing = false;
    for line in output.lines().map(strip_ansi) {
        let trimmed = line.trim();
        if listing {
            if line.starts_with(char::is_whitespace) && rust_test_name(trimmed) {
                if !names.iter().any(|name| name == trimmed) {
                    names.push(trimmed.to_owned());
                }
                continue;
            }
            listing = false;
        }
        if trimmed == "failures:" {
            listing = true;
        } else if let Some(counts) = trimmed.strip_prefix("test result: FAILED.") {
            failed_results += 1;
            counted += counts
                .split(';')
                .find_map(|part| part.trim().strip_suffix(" failed")?.parse::<usize>().ok())?;
        } else if trimmed.starts_with("error: test failed, to rerun pass") {
            rerun_errors += 1;
        } else if let Some(rest) = trimmed.strip_prefix("error: ") {
            let count = rest
                .strip_suffix(" targets failed:")
                .or_else(|| rest.strip_suffix(" target failed:"));
            if let Some(count) = count {
                targets_failed = Some(count.parse::<usize>().ok()?);
            }
        }
    }
    let targets = targets_failed.unwrap_or(rerun_errors);
    (failed_results > 0 && failed_results == targets && counted == names.len()).then_some(names)
}

/// Whether CI's `log` shows that its run went through all of its Rust tests instead of
/// stopping at the first target that failed: the claims gate's closing `N/M tests passed`,
/// nextest's `Summary … M tests run:` (not `N/M tests run:`, a run it cut short), or cargo's
/// `--no-fail-fast` closing `error: N targets failed:`.
fn ci_ran_every_test(log: &str) -> bool {
    let count = |word: &str| word.parse::<u64>().is_ok_and(|n| n > 0);
    log.lines().map(strip_ansi).any(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        words
            .windows(3)
            .any(|w| match (w[1], w[2].trim_end_matches(['.', ','])) {
                ("tests" | "test", "passed") => w[0]
                    .split_once('/')
                    .is_some_and(|(passed, all)| passed.parse::<u64>().is_ok() && count(all)),
                ("tests" | "test", "run:") | ("targets" | "target", "failed:") => count(w[0]),
                _ => false,
            })
    })
}

/// At most this many tests are named in a CI fix's warning about a check that fails only on
/// this worker.
const MAX_WARNED_TESTS: usize = 10;

/// What a CI fix's report says of a check that failed on this worker only in tests CI's own
/// run passed (see [`passed_in_ci`]), as a warning.
fn passed_in_ci_warning(check: &str, tests: &[String]) -> String {
    let listed = tests.len().min(MAX_WARNED_TESTS);
    let mut named = conflicts_named(&tests[..listed]);
    if tests.len() > listed {
        named += &format!(", and {} more", tests.len() - listed);
    }
    format!(
        "Warning: {} fails on this worker, passed in CI: {named}. CI verifies the fix on the \
         new head.",
        conflicts_named(&[check.to_owned()])
    )
}

/// The checks of a CI fix's round that failed only in tests CI's own run passed, with those
/// tests (issue #1301). A CI fix is judged by the tests CI's `log` names: once they pass here
/// (all batches of `failing` passed), a check whose `cargo test`
/// output names every failure it reports (see [`cargo_test_failures`]) doesn't stop the round
/// when none of those tests is
/// one CI's log names, the log shows CI ran all its tests (see [`ci_ran_every_test`]), and
/// the pull request's `head`, which CI ran on, has each test's function. Empty unless every
/// failed check is such a check: a round with any other failure stops as before.
async fn passed_in_ci(
    wt: &Worktree,
    head: &str,
    log: &str,
    failing: &[String],
    results: &[CheckResult],
) -> Vec<(String, Vec<String>)> {
    if failing.is_empty()
        || !failing
            .iter()
            .all(|name| results.iter().any(|r| r.name == *name && r.passed))
        || !ci_ran_every_test(log)
    {
        return Vec::new();
    }
    let ci_failing = failing_tests(log).cargo;
    let mut waived = Vec::new();
    for result in results.iter().filter(|r| !r.passed) {
        if failing.contains(&result.name) || result.stop_reason().is_some() {
            return Vec::new();
        }
        let Some(tests) = cargo_test_failures(&result.output) else {
            return Vec::new();
        };
        for test in &tests {
            let function = test_function(test);
            let ci_failed = ci_failing.iter().any(|t| test_function(t) == function);
            if ci_failed || !wt.declares_rust_fn(head, function).await {
                return Vec::new();
            }
        }
        waived.push((result.name.clone(), tests));
    }
    waived
}

/// The command a CI fix's round runs first, for the tests CI's log says failed, when it
/// `narrows` a check: one the round leaves to the pull request's CI, or the folder's check
/// named like the failed CI check. It is the folder's `cargo test` check (or plain
/// `cargo test` where CI runs some checks) filtered to those tests, and `node --test` with
/// the failing files.
fn failing_tests_check(log: &str, share: &Share, narrows: bool) -> Option<String> {
    if !narrows {
        return None;
    }
    let commands = failing_tests_batches(log, share, 0);
    (!commands.is_empty()).then(|| commands.join(" && "))
}

/// After a timeout give each smaller batch its own check deadline, not one deadline
/// for a shell command chaining them all together.
fn failing_tests_batches(log: &str, share: &Share, splits: usize) -> Vec<String> {
    failing_batches(&failing_tests(log), share, splits)
}

/// The commands that run the `failing` tests by name, in batches halved `splits` times.
fn failing_batches(failing: &FailingTests, share: &Share, splits: usize) -> Vec<String> {
    let mut commands = Vec::new();
    let mut add = |command: &str, tests: &[String]| {
        let size = (0..splits).fold(tests.len(), |n, _| n.div_ceil(2));
        for batch in tests.chunks(size.max(1)) {
            commands.push(format!("{command} {}", batch.join(" ")));
        }
    };
    let cargo_test = share
        .checks
        .values()
        .find(|command| command.trim_start().starts_with("cargo test"))
        .map(|command| command.trim())
        .or_else(|| (!share.ci_checks.is_empty()).then_some("cargo test"));
    if let Some(cargo_test) = cargo_test.filter(|_| !failing.cargo.is_empty()) {
        let mut command = cargo_test.to_owned();
        if !command.split_whitespace().any(|word| word == "--") {
            command += " --";
        }
        add(&command, &failing.cargo);
    }
    add("node --test", &failing.node);
    commands
}

/// Splits a step's checks into those it leaves to the pull request's CI and those it runs.
/// A check the boss left to CI is left only in work for a pull request of a folder whose CI
/// runs it; otherwise it runs here like the step's other checks.
pub(super) fn checks_to_run<'a>(
    task: &'a LlmTask,
    share: &Share,
    use_worktree: bool,
) -> (Vec<String>, Vec<&'a String>) {
    let to_ci = task.for_pull_request && use_worktree && share.pull_requests;
    let mut left: Vec<String> = Vec::new();
    let mut run: Vec<&String> = task.checks.iter().collect();
    for name in &task.left_to_ci {
        if run.contains(&name) || left.contains(name) {
            continue;
        }
        if to_ci && share.ci_checks.contains(name) {
            left.push(name.clone());
        } else {
            run.push(name);
        }
    }
    (left, run)
}

/// Says that a round merged its base first, as CI builds the pull request.
pub(super) fn merged_base_note(base: Option<&str>, merge: &str) -> String {
    let short: String = merge.chars().take(7).collect();
    let base = base.unwrap_or("the base");
    format!(" Merged {base} first in `{short}`, as CI builds the pull request merged with it.")
}

/// What a CI-fix round that waited for its slot finds once it has it (#2086).
enum AtSlot {
    /// The checks failing on its head now, the one to look at first first.
    Failing(Vec<FailedCheck>),
    /// It doesn't run: what the step waits for instead, and whether its head is still the one
    /// it was queued on.
    Dropped(String, bool),
}

/// What CI reports on `tip`, the head of pull request `number` of folder `share` that a CI-fix
/// round (`round`, as its card names it) was queued on, once the round has its slot (#2086):
/// CI may have changed while it waited, as when someone ran a failed check again or another
/// check failed. The round fixes the checks failing there now, as the step's `labels` count
/// them, each as the latest attempt of its check run failed: a check whose latest attempt
/// hasn't finished isn't failing, nor is one whose job the step re-ran
/// (`reruns`, by check name) while GitHub doesn't report its re-run yet. It doesn't run when
/// the pull request's head moved, or when no check fails there now: the step then waits for
/// GitHub's checks, as after a push.
async fn ci_at_slot(
    pulls: &dyn PullRequests,
    share: &str,
    number: u64,
    tip: &PullHead,
    labels: &[String],
    reruns: &[(String, CiRerun)],
    round: &str,
) -> Result<AtSlot> {
    let moved = |now: Option<&str>| {
        let short: String = tip.commit.chars().take(7).collect();
        let why = format!(
            "{round} didn't run: the pull request's head moved from `{short}` while it waited \
             for a slot"
        );
        let wait = match now {
            Some(head) => pushed_wait(head, &why),
            None => format!("waiting for GitHub to report the pull request's head ({why})"),
        };
        AtSlot::Dropped(wait, false)
    };
    let current = retry_transient(Repeat::Safe, || pulls.status(share, number)).await?;
    if matches!(current.state.as_str(), "MERGED" | "CLOSED") {
        let state = current.state.to_ascii_lowercase();
        let why = format!("{round} didn't run: the pull request was {state} while it waited");
        return Ok(AtSlot::Dropped(why, false));
    }
    if current.head.as_ref() != Some(tip) {
        return Ok(moved(
            current.head.as_ref().map(|head| head.commit.as_str()),
        ));
    }
    let failing = retry_transient(Repeat::Safe, || {
        pulls.failed_checks(share, number, &tip.commit, labels)
    })
    .await?;
    let Some(mut failing) = failing else {
        return Ok(moved(None));
    };
    failing.retain(|failed| {
        !reruns
            .iter()
            .any(|(name, rerun)| *name == failed.name && failed.rerun_pending(rerun))
    });
    if failing.is_empty() {
        let why = format!("{round} didn't run: no check fails there now");
        return Ok(AtSlot::Dropped(pushed_wait(&tip.commit, &why), true));
    }
    Ok(AtSlot::Failing(failing))
}

/// The failed checks `names`, as a CI fix's card names them: "failed check `ux`", or "failed
/// checks `ux`, `test`".
fn failed_words(names: &[String]) -> String {
    let checks = if names.len() == 1 { "check" } else { "checks" };
    format!("failed {checks} {}", conflicts_named(names))
}

/// What a CI fix does, as its card says: "fixing failed check `ux`".
fn fixing_words(names: &[String]) -> String {
    format!("fixing {}", failed_words(names))
}

/// The logs of a CI fix's failed checks as one text, for what the round reads in all of them:
/// the tests they name, and whether CI ran every test.
fn logs_text(failures: &[(FailedCheck, CiLog)]) -> String {
    let logs: Vec<&str> = failures.iter().map(|(_, log)| log.text.as_str()).collect();
    logs.join("\n")
}

/// What a CI fix's report says it read of its failed checks, as a sentence without its stop:
/// "Read the failed job's log", or with several checks, what it read of each.
fn read_words(failures: &[(FailedCheck, CiLog)]) -> String {
    let mut words = match failures {
        [(_, log)] => log.source.clone(),
        _ => {
            let read: Vec<String> = failures
                .iter()
                .map(|(check, log)| format!("{} for `{}`", log.source, check.name))
                .collect();
            read.join("; ")
        }
    };
    if let Some(first) = words.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    words
}

/// What a CI fix's or a merge's fix commit's comment says of why: the reason its model gave
/// (see [`FailedCheck::fix_reason`]), its own words, through the outbound filter (#2711, see
/// [`crate::outbound::filtered_inline`]), or that it gave none.
fn reason_words(reason: Option<String>) -> String {
    reason.map_or_else(
        || "The model gave no reason.".to_owned(),
        |reason| format!("Reason: {}", crate::outbound::filtered_inline(&reason)),
    )
}

/// What a CI fix's report says of the jobs re-run for GitHub's reasons, `reran` with the
/// checks it says it of, in their order.
fn reran_words(reran: &[(String, String)]) -> String {
    let notes: Vec<&str> = reran.iter().map(|(_, note)| note.as_str()).collect();
    notes.join(" ")
}

pub(super) struct FetchedPullBranch {
    repo: Repo,
    creds: GithubCredentials,
    pub(super) commit: String,
}

/// While a pull request step's round merges its base branch in, each progress it reports
/// says so (see [`Progress::merging`]), until this is dropped (#1943).
struct MergingRound(Option<std::sync::Arc<PullAsks>>);

impl MergingRound {
    fn start(asks: Option<std::sync::Arc<PullAsks>>) -> Self {
        if let Some(asks) = &asks {
            asks.merging
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Self(asks)
    }
}

impl Drop for MergingRound {
    fn drop(&mut self) {
        if let Some(asks) = &self.0 {
            asks.merging
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

pub(super) struct PullStatuses<'a> {
    pub(super) pulls: &'a dyn PullRequests,
    pub(super) share: &'a str,
    pub(super) report: &'a (dyn Fn(&str) + Sync),
    pub(super) leftovers: &'a workspace::Leftovers,
    pub(super) warned: bool,
    /// The head GitHub last took a status for, and that status's state.
    pub(super) last: Option<(String, CommitStatus)>,
}

impl PullStatuses<'_> {
    pub(super) async fn set(&mut self, head: &str, state: CommitStatus, description: &str) {
        match self
            .pulls
            .set_commit_status(self.share, head, state, description)
            .await
        {
            Ok(()) => self.last = Some((head.to_owned(), state)),
            // A status GitHub refused is worked out again on the next poll.
            Err(error) => {
                self.last = None;
                if !self.warned {
                    self.warned = true;
                    let note = format!("couldn't set the proofkin commit status: {error:#}");
                    (self.report)(&crate::redact::redact(&note).0);
                }
            }
        }
    }

    /// Works the step's own status on `head` out again from its state (#1388): what a person
    /// is needed for (`needs`; none: nothing), against the state GitHub `reported` for it.
    /// Once nothing needs a person, a status that isn't passing is success again. A person's
    /// ask for another try (`asked`) sets it whatever GitHub reports: success, or a failure
    /// that says what the step waits for, unless GitHub shows a failure already, in the words
    /// of the round that set it.
    pub(super) async fn work_out(
        &mut self,
        head: &str,
        reported: Option<&str>,
        needs: &[String],
        asked: bool,
    ) {
        let state = if needs.is_empty() {
            CommitStatus::Success
        } else {
            CommitStatus::Failure
        };
        let set_already = self
            .last
            .as_ref()
            .is_some_and(|(at, last)| at == head && *last == state);
        let go = match state {
            _ if set_already && !asked => false,
            CommitStatus::Success => asked || reported.is_some_and(|github| github != "SUCCESS"),
            _ => asked && !reported.is_some_and(|github| matches!(github, "FAILURE" | "ERROR")),
        };
        if go {
            let description = if needs.is_empty() {
                "Nothing needs a person now".to_owned()
            } else {
                format!("Needs a person: {}", needs.join("; "))
            };
            self.set(head, state, &description).await;
        }
    }
}

impl Inner {
    /// Runs a CI-fix round (`round`, as the step's card names it) on `tip`, the pull request's
    /// head, for failed checks `queued`, the one to look at first first, which GitHub reported
    /// failing there with the step's `labels`. `reruns` are the jobs re-run on `tip` for
    /// GitHub's reasons or known flakes, by their checks' names. Checks that failed only on
    /// known flakes (`flakes`) re-run instead, without a slot. It reads the first check's log
    /// before it waits for a slot, then CI again once it has one (#2086): the checks failing on
    /// its head then, each as the latest attempt of its check run failed, are what it fixes,
    /// with their logs. It doesn't run, and uses none of the step's rounds, once its head moved
    /// or no check fails there. Without a round left (`has_round`), a head that waited for main's
    /// fix can still take it, but not run a model.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn fix_pull_ci(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        tip: &PullHead,
        base: Option<&str>,
        closes: &[String],
        original: &str,
        signed: &Evidence,
        queued: &[FailedCheck],
        labels: &[String],
        reruns: &[(String, CiRerun)],
        round: &str,
        has_round: bool,
        fixes_left: usize,
        merger: Option<&str>,
        retry: &mut RetryRound,
        flakes: &mut FlakeReruns,
        statuses: &mut PullStatuses<'_>,
    ) -> CiRound {
        let report = |note: &str| self.pull_progress(id, task_id, opened, note);
        let redact = |text: &str| crate::redact::redact(text).0;
        let rerun_of = |name: &str| {
            reruns
                .iter()
                .find(|(check, _)| check == name)
                .map(|(_, rerun)| rerun)
        };
        let check = queued
            .first()
            .expect("a CI fix is queued for a failed check");
        let job = &check.name;
        // The checks the round fixes: those it was queued for, until it has its slot.
        let mut fixing: Vec<String> = queued.iter().map(|check| check.name.clone()).collect();
        // What the round's report says of re-runs, each with the check it says it of.
        let mut reran: Vec<(String, String)> = fixing
            .iter()
            .filter_map(|name| Some((name.clone(), rerun_of(name)?.tried(name))))
            .collect();
        retry.check_timeout = false;
        let mut waiting_on_comment = false;
        let mut has_main = false;
        let leftovers = statuses.leftovers;
        // Its last push failed (#4604): this try pushes the same commit, whatever main or the
        // checks do by now.
        let resends = retry.resends(&tip.commit);
        let result = async {
            self.pull_update_access(id, share)?;
            let (repo, mut creds) = pulls.merge_repository(&share.name).await?;
            if repo.path.canonicalize()? != share.path.canonicalize()? {
                bail!("the linked clone isn't the shared folder");
            }
            let default_base = base == Some(repo.branch.as_str());
            let unread = |error: anyhow::Error| {
                CiWork::Waiting(format!(
                    "waiting for GitHub: couldn't read main's P0 issues or push checks: {error:#}"
                ))
            };
            let waiting_to_rerun = |name: &str| {
                CiWork::Waiting(format!(
                    "waiting for the other jobs to finish before re-running `{name}`"
                ))
            };
            // Poll a held head without taking a slot or downloading its logs again.
            if default_base && !resends && retry.main.waited_for(queued) {
                match retry.main.update_wait(&repo, &creds).await {
                    Ok(Some(note)) => return Ok(CiWork::Waiting(note)),
                    Err(error) => return Ok(unread(error)),
                    Ok(None) => {}
                }
            } else if retry.main.waiting() && !resends {
                retry.end_main_wait(has_round);
                if !has_round {
                    return Ok(CiWork::Waiting(CHANGED_WHILE_WAITING.to_owned()));
                }
            }
            // A re-run of known flakes that waits for its run: this look reads that run alone.
            if !resends
                && flakes.waits_for(queued)
                && let Some(work) = CiWork::of_flakes(flakes.rerun(&repo, &creds).await?)
            {
                return Ok(work);
            }
            // So does a re-run of failures that look unrelated to the change (#4664).
            if !resends
                && flakes.unrelated.waits_for(queued)
                && let Some(work) = CiWork::of_flakes(
                    flakes.unrelated.start(&repo, &creds, opened.number).await?,
                )
            {
                return Ok(work);
            }
            let unread_flakes = |error: anyhow::Error| {
                CiWork::Waiting(format!("couldn't read known flaky tests: {error:#}"))
            };
            let say_wait = |note: &str| report(&format!("{round}: {note}"));
            let queued_wait = LogWait {
                head: &tip.commit,
                failed: queued,
                report: &say_wait,
            };
            // The logs of checks other than the first, and of checks found failing once the
            // round had its slot, with the attempts they are of: read without the slot, since
            // reading one can wait for its job's run to go on (#2968).
            let mut waited: Vec<(FailedCheck, CiLog)> = Vec::new();
            let current_checks = || {
                ci_at_slot(pulls, &share.name, opened.number, tip, labels, reruns, round)
            };
            let passed = async |check: &FailedCheck| {
                let why = format!(
                    "{round} didn't run: `{}` passed on a newer attempt while waiting for its log",
                    check.name
                );
                // Clear our pending status only if no other check fails on this head.
                match current_checks().await {
                    Ok(AtSlot::Dropped(_, true)) => CiWork::Dropped(pushed_wait(&tip.commit, &why), true),
                    Ok(AtSlot::Dropped(note, false)) => CiWork::Dropped(note, false),
                    Ok(AtSlot::Failing(_)) => CiWork::Waiting(why),
                    Err(error) => CiWork::Waiting(format!("{why}; couldn't recheck CI: {error:#}")),
                }
            };
            let status = if retry.main.waiting() && !resends {
                report(
                    "main's fix is in: updating the branch. Re-running the jobs can't pick up \
                     main's fix.",
                );
                "Updating the branch with main's fix".to_owned()
            } else {
                let lost = retry.lost_push.as_ref();
                let lost = lost.map_or_else(String::new, |lost| format!(". {lost}"));
                report(&format!("{round}: {}{lost}", fixing_words(&fixing)));
                format!("Fixing CI: {}", fixing.join(", "))
            };
            statuses.set(&tip.commit, CommitStatus::Pending, &status).await;
            // A try that a failure stopped after the model's checked fix of these checks goes
            // on with that fix, without reading the job's log or running the model again
            // (#1588).
            let queued_log = if retry.main.waiting()
                || retry.goes_on(&fixing.join(", "), &tip.commit)
            {
                None
            } else {
                // Read the log before taking a model slot: it can wait for the failed job's run
                // to go on (#2968).
                let Some(mut log) = pulls.ci_log(&share.name, check, &queued_wait).await? else {
                    return Ok(passed(check).await);
                };
                report(&format!("{round}: {} for failed check `{job}`", log.source));
                // No change fixes a failure of GitHub's: its jobs run again once instead.
                if rerun_of(job).is_none()
                    && check.on_actions()
                    && let Some(why) = &log.github_failure
                {
                    match check.rerun(&repo, &creds).await? {
                        Rerun::Started => {
                            let job = check.reran_for_github(why);
                            return Ok(CiWork::Reran(vec![job]));
                        }
                        Rerun::Waiting(_) => return Ok(waiting_to_rerun(job)),
                        Rerun::AlreadyTried => {
                            let it = if fixing.len() == 1 {
                                "It".to_owned()
                            } else {
                                format!("`{job}`")
                            };
                            reran.push((
                                job.clone(),
                                format!(
                                    "{it} failed for GitHub's reasons ({why}), but its run was \
                                     re-run before, so it wasn't re-run again."
                                ),
                            ));
                        }
                    }
                }
                // A re-run of known flakes needs no model, so it doesn't wait for a slot. The
                // other checks' logs are read here only when the first one's names flakes alone.
                if reran.is_empty() && !flakes.judged(queued) {
                    let first = [(check, &log)];
                    let mut jobs = match flakes.classify(&repo, &creds, closes, &first).await {
                        Ok(jobs) => jobs,
                        Err(error) => return Ok(unread_flakes(error)),
                    };
                    let others = if jobs.is_empty() { &[] } else { &queued[1..] };
                    for (at, failed) in others.iter().enumerate() {
                        let waits = LogWait { failed: &others[at..], ..queued_wait };
                        let Some(other) = pulls.ci_log(&share.name, failed, &waits).await? else {
                            return Ok(passed(failed).await);
                        };
                        report(&format!(
                            "{round}: {} for failed check `{}`",
                            other.source, failed.name
                        ));
                        waited.push((failed.clone(), other));
                    }
                    if !waited.is_empty() {
                        let all: Vec<_> = first
                            .into_iter()
                            .chain(waited.iter().map(|(failed, log)| (failed, log)))
                            .collect();
                        jobs = match flakes.classify(&repo, &creds, closes, &all).await {
                            Ok(jobs) => jobs,
                            Err(error) => return Ok(unread_flakes(error)),
                        };
                    }
                    if jobs.is_empty() {
                        if waited.len() + 1 == queued.len() {
                            flakes.judge(queued);
                        }
                    } else {
                        // CI may have changed while the logs were read.
                        match current_checks().await? {
                            AtSlot::Dropped(note, same_head) => {
                                return Ok(CiWork::Dropped(note, same_head));
                            }
                            AtSlot::Failing(failing) => {
                                flakes.hold(queued, jobs);
                                if flakes.waits_for(&failing)
                                    && let Some(work) =
                                        CiWork::of_flakes(flakes.rerun(&repo, &creds).await?)
                                {
                                    return Ok(work);
                                }
                            }
                        }
                    }
                }
                // Before the head's first CI fix, failures that all look unrelated to the change
                // run again once, without a model either (#4664). A re-run of a job GitHub
                // stopped doesn't count as this one.
                if default_base
                    && !resends
                    && !retry.requested
                    && retry.ci_repeat == 0
                    && queued.iter().all(FailedCheck::on_actions)
                    && !reruns.iter().any(|(_, rerun)| rerun.of_known_flakes())
                    && flakes.unrelated.may_judge(queued)
                    && worth_judging(&log)
                {
                    for (at, failed) in queued.iter().enumerate().skip(1) {
                        if waited.iter().any(|(read, _)| read.same_attempt(failed)) {
                            continue;
                        }
                        let waits = LogWait { failed: &queued[at..], ..queued_wait };
                        let Some(other) = pulls.ci_log(&share.name, failed, &waits).await? else {
                            return Ok(passed(failed).await);
                        };
                        report(&format!(
                            "{round}: {} for failed check `{}`",
                            other.source, failed.name
                        ));
                        waited.push((failed.clone(), other));
                    }
                    let mut logs = vec![(check.clone(), log.clone())];
                    logs.extend(waited.iter().cloned());
                    let head = (tip.branch.as_str(), tip.commit.as_str());
                    let look = &mut flakes.unrelated;
                    if let Some(why) = look.judge(&repo, &creds, head, queued, logs).await {
                        report(&format!("{round}: not re-running the failed jobs first: {why}"));
                    } else {
                        // CI may have changed while main's results were read.
                        match current_checks().await? {
                            AtSlot::Dropped(note, same_head) => {
                                return Ok(CiWork::Dropped(note, same_head));
                            }
                            AtSlot::Failing(failing) => {
                                // The next look judges the new set.
                                if !look.waits_for(&failing) {
                                    return Ok(CiWork::Waiting(
                                        "the failed checks changed; judging them again".to_owned(),
                                    ));
                                }
                                if let Some(work) = CiWork::of_flakes(
                                    look.start(&repo, &creds, opened.number).await?,
                                ) {
                                    return Ok(work);
                                }
                            }
                        }
                    }
                }
                // Its model gets the run's small artifacts too, read under the same rule as
                // the job's log (#1657).
                log.read_artifacts(check, &repo, &creds).await;
                Some(log)
            };
            let sorted = |names: &[String]| {
                let mut names = names.to_vec();
                names.sort();
                names
            };
            let request = retry.requested.then_some(RoundRequest::RetryCi);
            let (_slot, failing) = loop {
                let work = if retry.main.waiting() && !resends {
                    "update with main's fix"
                } else {
                    round
                };
                let slot = self
                    .take_round_slot(id, task_id, &share.name, work, request)
                    .await;
                // CI may have changed while the round waited for its slot (#2086).
                let failing = match current_checks().await? {
                    // A re-run can start between the poll and this recheck, or pass before a
                    // checked commit is pushed again.
                    AtSlot::Dropped(_, true) if retry.main.waiting() || resends => queued.to_vec(),
                    AtSlot::Failing(failing) => failing,
                    AtSlot::Dropped(note, same_head) => {
                        return Ok(CiWork::Dropped(note, same_head));
                    }
                };
                let names: Vec<String> = failing.iter().map(|failed| failed.name.clone()).collect();
                if sorted(&names) != sorted(&fixing) {
                    report(&format!(
                        "{round}: CI changed while the round waited for its slot: {}",
                        fixing_words(&names)
                    ));
                    statuses
                        .set(
                            &tip.commit,
                            CommitStatus::Pending,
                            &format!("Fixing CI: {}", names.join(", ")),
                        )
                        .await;
                }
                fixing.clone_from(&names);
                if retry.main.waiting() && !resends && !retry.main.waited_for(&failing) {
                    retry.end_main_wait(has_round);
                    if !has_round {
                        return Ok(CiWork::Waiting(CHANGED_WHILE_WAITING.to_owned()));
                    }
                }
                // Main can break again while the update waits for its slot.
                if retry.main.waiting() && !resends {
                    match retry.main.update_wait(&repo, &creds).await {
                        Ok(Some(note)) => return Ok(CiWork::Waiting(note)),
                        Err(error) => return Ok(unread(error)),
                        Ok(None) => {}
                    }
                }
                let kept =
                    retry.goes_on(&names.join(", "), &tip.commit) || retry.main.waiting();
                let unread = |failed: &FailedCheck| {
                    !kept
                        && !(queued_log.is_some() && failed.same_attempt(check))
                        && !waited.iter().any(|(read, _)| read.same_attempt(failed))
                };
                if !failing.iter().any(unread) {
                    break (slot, failing);
                }
                // It gives up its slot while it reads them, and takes one again after.
                drop(slot);
                let unread: Vec<FailedCheck> = failing.into_iter().filter(unread).collect();
                for (at, failed) in unread.iter().enumerate() {
                    let waits = LogWait { failed: &unread[at..], ..queued_wait };
                    let Some(log) = pulls.ci_log(&share.name, failed, &waits).await? else {
                        return Ok(passed(failed).await);
                    };
                    report(&format!(
                        "{round}: {} for failed check `{}`",
                        log.source, failed.name
                    ));
                    waited.push((failed.clone(), log));
                }
            };
            let names: Vec<String> = failing.iter().map(|failed| failed.name.clone()).collect();
            let name_hashes: Vec<String> = failing
                .iter()
                .map(|failed| failed.name_hash.clone())
                .collect();
            // The round's work, kept for its next try and handed on when its step moves, is
            // that of these checks.
            let checks = names.join(", ");
            // What it says of re-runs is of the checks it fixes now.
            reran.retain(|(name, _)| names.contains(name));
            for name in &names {
                if let Some(rerun) = rerun_of(name)
                    && !reran.iter().any(|(of, _)| of == name)
                {
                    reran.push((name.clone(), rerun.tried(name)));
                }
            }
            if retry.kept.is_some() && !retry.goes_on(&checks, &tip.commit) {
                retry.take_ci_work();
            }
            let (access, active) = self.pull_update_access(id, share)?;
            let comments = |base| CiComments::read(&repo, &creds, &tip.id, &tip.commit, base);
            if retry.kept.is_none() {
                retry.comments = retry_transient(Repeat::Safe, || comments(None)).await?;
                retry.updates.left = false;
            }
            let failures = if resends {
                report(&format!(
                    "{round}: pushing its last try's checked commit again, without running the \
                     model"
                ));
                None
            } else if retry.main.waiting() {
                let report = format!(
                    "Waited for main's fix: {}. Updated the branch for CI to try again.",
                    retry.main.reason()
                );
                retry.kept = Some(KeptRound::take_newer_base(
                    &tip.commit,
                    &checks,
                    access,
                    redact(&report),
                ));
                None
            } else if retry.kept.is_some() {
                report(&format!(
                    "{round}: going on with its last try's checked fix of {}, without running \
                     the model again",
                    failed_words(&names)
                ));
                None
            } else {
                let mut failures = Vec::new();
                // Whether the round read each one's log once it had had its slot, not before.
                let mut read_now = Vec::new();
                let mut queued_log = queued_log;
                for failed in failing {
                    // The log read before the slot is of the check's latest attempt still.
                    let log = match queued_log.take_if(|_| failed.same_attempt(check)) {
                        Some(log) => log,
                        None => {
                            let Some(at) = waited
                                .iter()
                                .position(|(read, _)| read.same_attempt(&failed))
                            else {
                                bail!("the round read no log of failed check `{}`", failed.name);
                            };
                            read_now.push(failures.len());
                            waited.swap_remove(at).1
                        }
                    };
                    failures.push((failed, log));
                }
                // Each check it read now that failed for GitHub's reasons, and why: when every
                // check that fails did, or failed only because those did, the first one's jobs
                // run again once instead.
                let github: Vec<(&FailedCheck, _)> = failures
                    .iter()
                    .enumerate()
                    .filter(|(at, (failed, _))| {
                        read_now.contains(at)
                            && failed.on_actions()
                            && rerun_of(&failed.name).is_none()
                    })
                    .filter_map(|(_, (failed, log))| Some((failed, log.github_failure.clone()?)))
                    .collect();
                let causes: Vec<_> = github.iter().map(|(failed, _)| *failed).collect();
                let following: Vec<_> = failures
                    .iter()
                    .filter(|(failed, log)| {
                        log.github_failure.is_none() && failed.follows(log, &causes)
                    })
                    .map(|(failed, _)| failed)
                    .collect();
                if let Some((first, why)) = github.first()
                    && github.len() + following.len() == failures.len()
                {
                    match first.rerun(&repo, &creds).await? {
                        Rerun::Started => {
                            // GitHub re-runs only that run's; another run's get their own look.
                            let mut jobs: Vec<_> = github
                                .iter()
                                .filter(|(failed, _)| failed.same_run(first))
                                .map(|(failed, why)| failed.reran_for_github(why))
                                .collect();
                            jobs.extend(
                                following
                                    .iter()
                                    .filter(|failed| failed.same_run(first))
                                    .map(|failed| failed.reran_after()),
                            );
                            return Ok(CiWork::Reran(jobs));
                        }
                        Rerun::Waiting(_) => return Ok(waiting_to_rerun(&first.name)),
                        Rerun::AlreadyTried => reran.push((
                            first.name.clone(),
                            format!(
                                "`{}` failed for GitHub's reasons ({why}), but its run was \
                                 re-run before, so it wasn't re-run again.",
                                first.name
                            ),
                        )),
                    }
                }
                let failed: Vec<_> = failures.iter().map(|(failed, _)| failed.clone()).collect();
                if !flakes.judged(&failed) {
                    let logs: Vec<_> = failures.iter().map(|(failed, log)| (failed, log)).collect();
                    let jobs = match flakes.classify(&repo, &creds, closes, &logs).await {
                        Ok(jobs) => jobs,
                        Err(error) => return Ok(unread_flakes(error)),
                    };
                    if !reran.is_empty() || jobs.is_empty() {
                        flakes.judge(&failed);
                    } else {
                        flakes.hold(&failed, jobs);
                        if let Some(work) = CiWork::of_flakes(flakes.rerun(&repo, &creds).await?) {
                            return Ok(work);
                        }
                    }
                }
                retry.flakes = flakes.known.clone();
                retry.main = if default_base {
                    match MainFailures::read(&repo, &creds, closes, &failures).await {
                        Ok(main) => main,
                        Err(error) => return Ok(unread(error)),
                    }
                } else {
                    MainFailures::default()
                };
                if retry.main.all() {
                    drop(_slot);
                    let mut note = redact(&retry.main.wait_note());
                    note += &retry.comments.followed();
                    retry.main.wait_for(failed);
                    if let Err(error) = retry_transient(Repeat::IfUnsent, || {
                        pulls.comment(&share.name, &tip.id, &note)
                    })
                    .await
                    {
                        note += &redact(&format!("; couldn't comment on GitHub: {error:#}"));
                    }
                    return Ok(CiWork::Waiting(note));
                }
                // A comment stop applies to the attempts the fix actually saw at its slot,
                // which need not be the ones that queued it.
                retry.compared = failed;
                if retry.comments.wait() {
                    retry.kept = Some(KeptRound::take_newer_base(
                        &tip.commit,
                        &checks,
                        access,
                        "A comment asks to wait for main. Updated the branch for CI to try again."
                            .to_owned(),
                    ));
                    None
                } else {
                    // Its model gets the first check's run's small artifacts (#1657); of the
                    // others, their logs.
                    for (at, (failed, log)) in failures.iter_mut().enumerate() {
                        if at > 0 {
                            log.drop_artifacts();
                        } else if read_now.contains(&at) {
                            log.read_artifacts(failed, &repo, &creds).await;
                        }
                    }
                    let look = &mut flakes.unrelated;
                    look.add_first_logs(&creds, &repo.slug, &mut failures).await;
                    Some(failures)
                }
            };
            let remote = creds
                .fetch_pr_branch(&repo, &tip.branch)
                .await
                .map_err(|error| retry.before_push(error))?;
            if remote != tip.commit {
                return Ok(CiWork::Dropped(
                    format!("{round}: the remote head moved; checking CI on the new head"),
                    false,
                ));
            }
            let mut wt = Worktree::for_pull_request(
                &repo.path,
                &self.worktrees_dir.join(&share.name),
                &tip.branch,
                &tip.commit,
            )
            .await?;
            wt.commit_as_owner(self.commit_author.as_deref(), &share.name)
                .await;
            let _workspace = self.workspaces.worktree(&wt.path, leftovers);
            let mut model = if let Some(failures) = failures {
                let (mut merged, base_commit) =
                    Self::merge_pull_base_at(&repo, &creds, &mut wt, base).await?;
                retry.pull_changes = wt
                    .pull_proofkin_files(base_commit.as_deref(), &tip.commit)
                    .await?;
                // A fix commit would retain this provisional merge even if the late
                // merge refused the same red base (it is already an ancestor).
                if merged.is_some()
                    && let Some(commit) = &base_commit
                    && let Ok(crate::pulls::ChecksVerdict::Failed(_)) =
                        creds.commit_checks(&repo.slug, commit).await
                {
                    wt.reset_to(&tip.commit).await?;
                    merged = None;
                }
                let logs = logs_text(&failures);
                let logs = retry.main.for_fix(&logs);
                let logs = retry.flakes.for_fix(&logs);
                let caused = match &base_commit {
                    Some(commit) => Self::ci_failure_caused(&wt, commit, &logs).await,
                    None => None,
                };
                // It hands on its work if the step moves while it runs, and goes on with the
                // work the peer it moved from handed on for it (#1600).
                self.kept_can_be_read(id, task_id, &tip.commit, Some(checks.as_str()))?;
                let handed = self
                    .carry_round(
                        id,
                        task_id,
                        opened,
                        round,
                        &mut wt,
                        &tip.commit,
                        Some(checks.as_str()),
                        Vec::new(),
                        (&retry.pull_changes, &[]),
                        &mut retry.updates,
                    )
                    .await;
                Some((failures, caused, merged, handed))
            } else {
                None
            };
            loop {
                let changed = matches!(retry.ci_instructions, CiInstructions::Changed);
                if let Some((failures, caused, merged, mut handed)) = model.take() {
                    // A lessons repair pushes only what its rules allow (#2816): its model runs
                    // again, told why, when its change breaks a lesson line rule (#3032), as often
                    // in all of the round's tries.
                    retry.model.limit = pulls.maintenance_model_limit();
                    let fix = loop {
                        let fixed = on_heap(|| {
                            self.run_pull_task(
                                id,
                                task_id,
                                access,
                                &active,
                                &wt,
                                PullTask::Ci(&failures, caused.as_deref(), &tip.commit),
                                round,
                                signed,
                                retry,
                                pulls.maintenance_check_timeout(),
                                handed.take(),
                            )
                        })
                        .await;
                        let fixed = match fixed {
                            Ok(fixed) => fixed,
                            Err(error) if error.is::<NoCiChange>() => break None,
                            Err(error) => return Err(WorkFailed::hold(error)),
                        };
                        let message =
                            authorship::with_trailers(&format!("Fix CI: {checks}"), &fixed.ai);
                        let commit = wt.commit_pull_changes(&fixed.tree, &message).await?;
                        let from = merged.as_deref().unwrap_or(&tip.commit);
                        if self
                            .check_lessons_round(
                                id,
                                task_id,
                                opened,
                                &wt,
                                from,
                                &commit,
                                &mut retry.lessons_retried,
                            )
                            .await?
                        {
                            retry.failures.clear();
                            continue;
                        }
                        break Some((fixed, commit));
                    };
                    let mut details = format!("{}. ", read_words(&failures));
                    if !retry.main.is_empty() {
                        details += &format!("Left to main: {}. ", retry.main.reason());
                    }
                    if !reran.is_empty() {
                        details += &format!("{} ", reran_words(&reran));
                    }
                    let named = conflicts_named(&names);
                    let kept = if let Some((fixed, commit)) = fix {
                        let paths = wt
                            .pull_changed_files(&commit)
                            .await
                            .context("listing the files changed by the CI fix")?;
                        const MAX_FILES: usize = 30;
                        let listed = paths.len().min(MAX_FILES);
                        let mut files = conflicts_named(&paths[..listed]);
                        if paths.len() > listed {
                            files += &format!(", and {} more", paths.len() - listed);
                        }
                        let reason = reason_words(fixed.ci_reason);
                        details += &fixed.details;
                        if let Some(merge) = &merged {
                            details += &merged_base_note(base, merge);
                        }
                        let report = format!(
                            "{}\n\n{reason}\n\n{}",
                            redact(&format!("Fixed CI: {named}. Changed files: {files}.")),
                            redact(&details),
                        );
                        let logs = logs_text(&failures);
                        let logs = retry.main.for_fix(&logs);
                        let logs = retry.flakes.for_fix(&logs);
                        let fact =
                            crate::repo_lessons::Observed::ci_fix(&checks, &logs, &commit, &paths)
                                .of_checks(&name_hashes);
                        if !changed {
                            retry.ci_instructions = CiInstructions::Checked { failures, caused };
                        }
                        KeptRound {
                            head: tip.commit.clone(),
                            check: Some(checks.clone()),
                            merged,
                            commit: Some(commit),
                            pushed: false,
                            access,
                            status: format!("Fixed CI: {checks}"),
                            report,
                            replies: Vec::new(),
                            fact: Some(fact),
                            late: None,
                            unpushed: None,
                            failing: None,
                        }
                    } else {
                        let report = redact(&format!(
                            "No change to fix {named} here. Updated the branch for CI to try again.\n\n{}",
                            details.trim_end()
                        ));
                        KeptRound::take_newer_base(&tip.commit, &checks, access, report)
                    };
                    retry.kept = Some(kept);
                }
                let kept = retry.kept.as_mut().expect("the fix's checked work is kept");
                let held = kept.commit.is_none() && retry.comments.holds();
                if !kept.pushed && !resends {
                    // The base's latest commit goes in right before the push (#2804): a later try,
                    // after a push that failed, merges it again if it moved on. Without a fix,
                    // merge onto the original head, not the model's provisional merge: the latest
                    // base must pass the same CI guard and merge checks as any other update.
                    let adjusted = retry
                        .rust
                        .for_merge(&active, signed, || self.controls.ci_rust_allowed());
                    let (checks, work) = adjusted
                        .as_ref()
                        .map_or((&active, signed), |(share, signed)| (share, signed));
                    let push = if retry.main.waiting() {
                        Push::MainFix(opened, original, &mut retry.loaded, &mut retry.check_timeout)
                    } else {
                        Push::Ci(opened, original, &mut retry.loaded, &mut retry.check_timeout)
                    };
                    let late = Box::pin(self.merge_base_before_push(
                        id,
                        task_id,
                        push,
                        kept.access,
                        checks,
                        &mut wt,
                        work,
                        (&repo, &creds),
                        if held && !default_base { None } else { base },
                        kept.commit.as_deref().unwrap_or(&tip.commit),
                        kept.late.take().filter(|_| kept.commit.is_some()),
                        Some(&retry.comments),
                        &mut retry.passed_trees,
                        pulls.maintenance_check_timeout(),
                    ))
                    .await;
                    let late = match late {
                        Ok(late) => late,
                        Err(error) => {
                            let Some(why) = error.downcast_ref::<MainNotReady>() else {
                                return Err(self
                                    .keep_checked_work(id, task_id, &mut wt, kept, error)
                                    .await);
                            };
                            let note = retry.main.not_ready(why);
                            retry.kept = None;
                            return Ok(CiWork::Waiting(note));
                        }
                    };
                    kept.late = Some(late);
                    if let Some(asks) = self.pull_asks(id, task_id) {
                        asks.drop_kept();
                    }
                }
                if (held || retry.main.waiting())
                    && kept.late.as_ref().is_none_or(|late| late.commit.is_none())
                {
                    let why = kept.late.as_ref().and_then(|late| late.note.as_deref())
                        .unwrap_or("there is no newer main to take");
                    if held {
                        if changed {
                            let asked = if retry.comments.wait() {
                                "The new comment asked to wait for main"
                            } else {
                                "The new comments leave no fix to push"
                            };
                            bail!(CommentStop(format!("{asked}, but {why}")));
                        }
                        waiting_on_comment = true;
                        bail!("{why}");
                    }
                    has_main = kept.late.as_ref().is_some_and(|late| late.note.is_none());
                    bail!("Waited for main's fix ({}), but {why}", retry.main.reason());
                }
                // A status read can itself wait for GitHub. Read the instructions last,
                // after that wait and the merge's checks, on every pass through the loop.
                let current =
                    retry_transient(Repeat::Safe, || pulls.status(&share.name, opened.number)).await?;
                if current.head.as_ref() != Some(tip) {
                    bail!("the pull request closed or its head changed while fixing CI");
                }
                // The next look at the pull request drops the commit, made for another base.
                if kept.retargeted(current.base.as_deref()).is_some() {
                    let why = "CI fix didn't push its kept commit: the pull request's base changed";
                    statuses
                        .set(&tip.commit, CommitStatus::Success, why)
                        .await;
                    return Ok(CiWork::Dropped(why.to_owned(), false));
                }
                if kept.commit.is_none() && current.base.as_deref() != base {
                    bail!("the pull request's base changed while fixing CI");
                }
                if kept.pushed {
                    break;
                }
                // Comments since the failed push are the next round's: they change nothing in
                // the commit this try pushes again, nor make its push a free one.
                if resends {
                    retry.updates.left = false;
                    break;
                }
                // This read can wait for GitHub too, and the push leases only the head: a merge
                // of the base alone goes only to a pull request that still has that base.
                let merged_base = base.filter(|_| kept.commit.is_none());
                let latest = retry_transient(Repeat::Safe, || comments(merged_base)).await?;
                retry.updates.left = false;
                if latest == retry.comments {
                    break;
                }
                let checked = matches!(retry.ci_instructions, CiInstructions::Checked { .. });
                if !retry.updates.take(1, checked) {
                    break;
                }
                let CiInstructions::Checked { failures, caused } =
                    std::mem::replace(&mut retry.ci_instructions, CiInstructions::Changed)
                else {
                    unreachable!("only a checked fix can continue")
                };
                if self.pull_update_access(id, share)?.0 < kept.access {
                    bail!("the requester's access changed while fixing CI");
                }
                if latest.wait() {
                    retry.comments = latest;
                    retry.kept = Some(KeptRound::take_newer_base(
                        &tip.commit,
                        &checks,
                        access,
                        "Updated the branch for CI to try again.".to_owned(),
                    ));
                    continue;
                }
                report(&format!(
                    "{round}: {CI_COMMENT} Continuing from the checked fix with the new comments."
                ));
                let merged = retry.resume_edits(&mut wt).await?;
                self.carry_revised_round(
                    id,
                    task_id,
                    &mut wt,
                    &tip.commit,
                    Some(&checks),
                    Vec::new(),
                    retry.updates.continued(),
                );
                model = Some((failures, caused, merged, None));
                retry.comments = latest;
            }
            let kept = retry.kept.as_mut().expect("the fix's checked work is kept");
            let (commit, late) = kept.ci_commits()?;
            if self.pull_update_access(id, share)?.0 < kept.access {
                bail!("the requester's access changed while fixing CI");
            }
            let pushed = late.unwrap_or(commit).to_owned();
            if !kept.pushed {
                let linked = (&repo, &mut creds);
                let branches = (tip.branch.as_str(), base);
                self.push_kept(pulls, id, task_id, share, branches, linked, kept)
                    .await?;
            }
            let mut summary = kept.report.clone();
            if let Some(note) = kept.late.as_ref().and_then(|late| late.note.as_deref()) {
                summary += &format!("\n\n{}", redact(note));
            }
            if let Err(error) =
                Self::record_pull_update(&wt, opened.number, original, &pushed).await
            {
                summary += &redact(&format!(" Couldn't advance the local branch: {error:#}"));
            }
            let merge = kept.late.as_ref().and_then(|late| late.commit.as_deref());
            let fact = kept.fact.clone().map(|fact| fact.published(merge));
            Ok::<_, anyhow::Error>(CiWork::Fixed(pushed, summary, fact.map(Box::new)))
        }
        .await;
        let result = match result {
            Ok(CiWork::Waiting(note)) => {
                self.pull_wait(id, task_id, opened, &redact(&note), Waiting::Github);
                return CiRound::Dropped;
            }
            Ok(CiWork::Reran(jobs)) => return CiRound::Reran(jobs),
            Ok(CiWork::Person(why)) => {
                let why = redact(&why);
                let failure = |(at, state): &(String, CommitStatus)| {
                    *at == tip.commit && *state == CommitStatus::Failure
                };
                if !statuses.last.as_ref().is_some_and(failure) {
                    let description = format!("Needs a person: {why}");
                    statuses
                        .set(&tip.commit, CommitStatus::Failure, &description)
                        .await;
                }
                return CiRound::Person(why);
            }
            // It ran nothing: the step waits for the checks, as after a push (#2086).
            Ok(CiWork::Dropped(note, same_head)) => {
                if same_head {
                    statuses
                        .set(
                            &tip.commit,
                            CommitStatus::Success,
                            "CI fix didn't run: no check fails now",
                        )
                        .await;
                }
                self.pull_wait(id, task_id, opened, &redact(&note), Waiting::Github);
                return CiRound::Dropped;
            }
            Ok(CiWork::Fixed(commit, summary, fact)) => {
                Ok((commit, summary, fact.map(|fact| *fact)))
            }
            Err(error) if resends => Err(retry.before_push(error)),
            Err(error) => Err(error),
        };
        // A try the machine or GitHub's connection stopped waits for a later one, which goes on
        // with the model's checked fix if the try kept it (#1588).
        if result
            .as_ref()
            .is_err_and(|error| retry.defer_transient(error, pulls))
        {
            return CiRound::Fixed(None, fixing);
        }
        retry.done = true;
        retry.lacks_main = result.is_err() && retry.main.waiting() && !has_main;
        flakes.settle(queued);
        let changed = retry.ci_comments_changed();
        let comment_stop = result
            .as_ref()
            .is_err_and(|error| error.is::<CommentStop>());
        let push_failed = result
            .as_ref()
            .err()
            .and_then(|error| error.downcast_ref::<PushFailed>())
            .map(PushFailed::refusal);
        let next_fix = !changed
            && push_failed.is_none()
            && fixes_left > 1
            && retry.check_timeout
            && retry.stops_exhausted()
            && !retry.main.waiting();
        // A fix whose push failed stays with the round for a later try, with its logs (#4604).
        let kept = if let Some(refusal) = &push_failed {
            if let Some(kept) = &mut retry.kept
                && let Some(unpushed) = &mut kept.unpushed
            {
                unpushed.why.clone_from(refusal);
            }
            None
        } else {
            retry.take_ci_work()
        };
        // A fix whose last try GitHub's connection stopped says so on the step's card.
        let gave_up = result
            .as_ref()
            .err()
            .and_then(Stop::of)
            .and_then(Stop::gave_up);
        let named = conflicts_named(&fixing);
        let mut failure_note = if next_fix {
            format!("Trying the next CI fix for {named}")
        } else if comment_stop {
            format!("{CI_COMMENT} The round stopped without pushing or using a CI fix: {named}")
        } else if waiting_on_comment {
            "CI needs a person: a comment asks to wait for main".to_owned()
        } else {
            format!("CI needs a person: {named}")
        };
        if !retry.rust.note.is_empty() {
            failure_note += &format!("; {}", retry.rust.note);
        }
        let (head, summary, fact) = match result {
            Ok((commit, summary, fact)) => {
                let fixed = kept.expect("the CI round pushed its kept work");
                statuses
                    .set(&commit, CommitStatus::Success, &fixed.status)
                    .await;
                (Some(commit), summary, fact)
            }
            Err(error) => {
                let mut summary = redact(&format!("{failure_note}. {}", why_failed(&error)));
                if push_failed.is_some()
                    && let Some(kept) = &retry.kept
                {
                    let lessons = self.lessons_repair(id, task_id).is_some();
                    summary += &format!("\n\n{}", kept.kept_words(lessons));
                }
                if !reran.is_empty() {
                    summary += &format!("\n\n{}", redact(&reran_words(&reran)));
                }
                // Keep the baseline note in the round report, not the commit status.
                let description = summary.lines().next().unwrap_or(&summary);
                if !next_fix {
                    statuses
                        .set(&tip.commit, CommitStatus::Failure, description)
                        .await;
                }
                if comment_stop {
                    failure_note = description.to_owned();
                    retry.ci_instructions = CiInstructions::Stopped(Some(failure_note.clone()));
                } else if changed && push_failed.is_none() {
                    summary += &format!("\n\n{CI_COMMENT} {CI_UNUSED}");
                    retry.ci_instructions = CiInstructions::Stopped(None);
                }
                (None, summary, None)
            }
        };
        retry.needs_person = head.is_none() && !next_fix;
        let extra = retry.requested && fixes_left == 0;
        let mut marker = reviews::ci_marker(&tip.commit, retry.ci_repeat, extra);
        if next_fix {
            marker = format!("{}\n{marker}", reviews::ci_next_marker(retry));
        }
        let basis = pull_work_basis(original, &tip.commit, head.as_deref(), merger);
        let summary = if changed && head.is_some() {
            format!("{summary}\n\n{}", ci_continued(retry))
        } else {
            summary
        };
        let summary = match retry.lost_push.take() {
            Some(lost) => format!("{summary}\n\n{}", redact(&lost)),
            None => summary,
        };
        let summary = format!("{summary}{}\n\n{basis}", retry.comments.followed());
        let free_push =
            changed && head.is_some() && retry.ci_comments_free() && !retry.main.waiting();
        if free_push {
            marker = reviews::CI_FREE_PUSH.to_owned();
        }
        let unpushed = retry.unpushed().and_then(|(kept, _)| kept.tip());
        if let Some(commit) = unpushed {
            marker = reviews::ci_unpushed_marker(&tip.commit, commit);
        }
        let body = format!("{summary}\n\n{marker}");
        let comment = if unpushed.is_none()
            && !free_push
            && (retry.ci_stopped(fixes_left) || retry.main.waiting())
        {
            &summary
        } else {
            &body
        };
        let posted = match retry_transient(Repeat::IfUnsent, || {
            pulls.comment(&share.name, &tip.id, comment)
        })
        .await
        {
            Ok(()) => summary.clone(),
            Err(error) => {
                let why = redact(&format!("{error:#}"));
                format!("{summary}; couldn't comment on GitHub: {why}")
            }
        };
        // The round's report goes with the step's wait.
        let (note, waiting) = match &head {
            Some(commit) if retry.main.waiting() => (
                pushed_wait(commit, "Updated the branch with main's fix"),
                Waiting::Github,
            ),
            Some(commit) => (
                pushed_wait(commit, &ci_push_note(&named, retry)),
                Waiting::Github,
            ),
            None if next_fix => (failure_note, Waiting::Retry),
            None => {
                let mut note = failure_note;
                if let Some(gave_up) = &gave_up {
                    note += &format!(": {gave_up}");
                } else if let Some(refusal) = &push_failed {
                    note += &format!(": the fix passed its checks, but {refusal}");
                }
                (note, Waiting::Person)
            }
        };
        let mut round = if retry.main.waiting() {
            crate::retro::PullRound::update(head.is_some())
        } else {
            crate::retro::PullRound::ci(fixing.clone(), head.is_some())
        };
        round.push_failed = push_failed;
        self.pull_round_ended(id, task_id, opened, &note, waiting, &posted, round, fact);
        if next_fix {
            CiRound::NextFix
        } else {
            CiRound::Fixed(head, fixing)
        }
    }

    /// Pushes a review round's or CI fix's checked work `kept` to the pull request's branch,
    /// which merges into the second of `branches`, and gives the commit that is now its head. A
    /// push the host refuses goes once more, the same commit with a fresh token (#4604): the
    /// round read `linked`'s token when it began, and it can expire or be revoked while the
    /// model and the checks run. If that fails too, or GitHub's connection does, which a later
    /// try answers, the round keeps the work ([`PushFailed`]), noting whether GitHub refused the
    /// commit itself. A branch that moved is the caller's to look at ([`branch_moved`]), with
    /// the fresh token, which replaces `linked`'s.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn push_kept(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        branches: (&str, Option<&str>),
        linked: (&Repo, &mut GithubCredentials),
        kept: &mut KeptRound,
    ) -> Result<String> {
        let (branch, base) = branches;
        let (repo, creds) = linked;
        let (commit, late) = kept.ci_commits()?;
        let tip = late.unwrap_or(commit).to_owned();
        let (head, merged) = (kept.head.as_str(), kept.merged.as_deref());
        let log_failure = |error: &anyhow::Error| self.log_failed_push(id, task_id, head, error);
        let pushed = creds
            .push_pr_commit_once(repo, branch, head, merged, commit, late)
            .await
            .inspect_err(log_failure);
        let failed = match pushed {
            Ok(()) => None,
            Err(error) if branch_moved(&error) => return Err(error),
            Err(error) if Stop::of(&error).is_some() => Some(PushFailed::new(&error, "")),
            Err(error) => {
                if self.pull_update_access(id, share)?.0 < kept.access {
                    bail!("the requester's access changed before the round's push");
                }
                match Self::fresh_credentials(pulls, share, repo).await {
                    Err(why) => {
                        let tried = format!("(couldn't get a fresh token to try again: {why:#})");
                        Some(PushFailed::new(&error, &tried))
                    }
                    Ok(fresh) => {
                        *creds = fresh;
                        let again = creds
                            .push_pr_commit_once(repo, branch, head, merged, commit, late)
                            .await
                            .inspect_err(log_failure);
                        match again {
                            Ok(()) => None,
                            Err(error) if branch_moved(&error) => return Err(error),
                            Err(error) => {
                                Some(PushFailed::new(&error, "(tried again with a fresh token)"))
                            }
                        }
                    }
                }
            }
        };
        let Some(failed) = failed else {
            kept.pushed = true;
            kept.unpushed = None;
            self.log_push(id, task_id, &tip, branch);
            return Ok(tip);
        };
        let before = kept.unpushed.take();
        let ended = before.as_ref().is_some_and(|unpushed| unpushed.ended);
        let held = match before.and_then(|unpushed| unpushed.held) {
            Some(held) if held.holds(&tip) => Some(held),
            _ => KeptCommit::hold(&repo.path, &tip)
                .await
                .inspect_err(|error| eprintln!("could not hold kept commit {tip}: {error:#}"))
                .ok(),
        };
        kept.unpushed = Some(Unpushed {
            why: failed.refusal(),
            seen: Vec::new(),
            held,
            ended,
            base: base.map(str::to_owned),
            refused: failed.refuses_commit(),
        });
        Err(failed.into())
    }

    /// Runs each of the `commands` that run failed tests by name in `dir`, as the check named
    /// with it in `names`, and gives their results in the same order. Each has a deadline of its
    /// own: one that times out doesn't keep the next from running, as another stop of the
    /// machine does. One in which a test other than CI's failed `tests` failed before it timed
    /// out counts as that failure instead ([`failed_before_timeout`]).
    #[allow(clippy::too_many_arguments)]
    async fn run_failed_tests(
        &self,
        (id, task_id): (&EndpointId, u64),
        dir: &Path,
        tests: &[String],
        names: &[String],
        commands: &[String],
        attempt: (u32, u32),
        timeout: Duration,
    ) -> Vec<CheckResult> {
        let mut results = Vec::new();
        for (name, command) in names.iter().zip(commands) {
            let batch = [(name, Some(command))];
            let batch = batch.as_slice();
            let (live, mut lines) = tokio::sync::mpsc::unbounded_channel();
            let mut perf = Vec::new();
            let perf = &mut perf;
            let (mut ran, _) = on_heap(move || {
                self.run_task_checks_with(
                    id,
                    task_id,
                    dir,
                    batch,
                    attempt,
                    timeout,
                    None,
                    None,
                    perf,
                    None,
                    Some(live),
                )
            })
            .await;
            let mut said = String::new();
            while let Ok(text) = lines.try_recv() {
                said += &text;
            }
            for result in ran.iter_mut().filter(|r| r.timed_out()) {
                if let Some(output) = failed_before_timeout(tests, command, &said, &result.output) {
                    result.output = output;
                }
            }
            let stopped = ran
                .iter()
                .any(|r| r.stop_reason().is_some() && !r.timed_out());
            results.extend(ran);
            if stopped {
                break;
            }
        }
        results
    }

    /// Reads the failed tests again for a review round about to push its checked work `kept`
    /// to the pull request's head, which `status` has (#4940), and runs by name those CI named
    /// since that work's checks, on the commit it pushes. One that fails doesn't keep the work
    /// from its push: it is left to a CI fix. An error when a test CI didn't name fails too, as
    /// nothing says then that only CI's tests are broken.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_late_failures(
        &self,
        id: &EndpointId,
        task_id: u64,
        watch: &ReviewWatch<'_>,
        (access, share): (Access, &Share),
        wt: &mut Worktree,
        (head, status): (&str, &crate::pulls::Status),
        kept: &mut KeptRound,
        retry: (&mut crate::pulls::ci::ReviewCi, usize),
        timeout: Duration,
    ) -> Result<LateFailures> {
        let (review_ci, splits) = retry;
        let (Some(from), Some(tip)) = (&watch.ci, kept.tip().cloned()) else {
            return Ok(LateFailures::None);
        };
        // The base merged in since may fix a failed test, or break one that passed.
        let tree = wt.tree_of(&tip).await?;
        let ran_before = review_ci.push_tree(&tree);
        let read = review_ci.refresh(
            watch.pulls,
            &share.name,
            watch.number,
            head,
            status,
            from,
            review_failures,
        );
        match read.await {
            Ok(true) if review_ci.asked => return Ok(LateFailures::Limited),
            Ok(_) => {}
            Err(error) => {
                let why = format!("Couldn't refresh failed tests before the push: {error:#}");
                let why = crate::redact::redact(&why).0;
                self.log_event(id, task_id, EventKind::Tool, Some(false), &why);
            }
        }
        let new = review_ci.not_run();
        if new.is_empty() {
            return Ok(LateFailures::None);
        }
        let mut failing = failing_tests(&with_named_failures(&review_ci.fix_logs()));
        failing.cargo.retain(|test| new.contains(test));
        failing.node.retain(|test| new.contains(test));
        let commands = if access.min(kept.access) >= Access::Full {
            failing_batches(&failing, share, splits)
        } else {
            Vec::new()
        };
        let mut left = Vec::new();
        if !commands.is_empty() {
            // A later try's worktree is at the pull request's head.
            wt.reset_to(&tip).await?;
            let names = failing_tests_names(share, &[], commands.len());
            let step = (id, task_id);
            let results = self
                .run_failed_tests(
                    step,
                    &wt.path,
                    review_ci.tests(),
                    &names,
                    &commands,
                    (1, 1),
                    timeout,
                )
                .await;
            wt.reset_to(&tip).await?;
            if let Some((_, why)) = results
                .iter()
                .filter(|r| !r.timed_out())
                .find_map(stopped_check)
            {
                return Err(MachineStop(why).into());
            }
            left = still_failing(review_ci.tests(), &commands, &results)?;
        }
        review_ci.note_run(&tree);
        let ran = |test: &&String| {
            let mut words = commands.iter().flat_map(|c| c.split_whitespace());
            words.any(|word| word == test.as_str())
        };
        let passed: Vec<String> = new
            .iter()
            .filter(ran)
            .filter(|test| !left.contains(test))
            .cloned()
            .collect();
        let since: Vec<String> = new
            .iter()
            .filter(|test| !ran_before.contains(test))
            .cloned()
            .collect();
        let mut said = Vec::new();
        if !since.is_empty() {
            let since = conflicts_named(&since);
            said.push(format!("Failed tests in CI since those checks: {since}."));
        }
        if !passed.is_empty() {
            let passed = conflicts_named(&passed);
            said.push(format!(
                "Run by name right before the push, {passed} passed."
            ));
        }
        if !said.is_empty() {
            kept.report += &format!("\n\n{}", said.join(" "));
        }
        for test in left {
            if !review_ci.remaining.contains(&test) {
                review_ci.remaining.push(test);
            }
        }
        Ok(LateFailures::Ran)
    }

    /// The account's token read again, for the same repository and clone.
    async fn fresh_credentials(
        pulls: &dyn PullRequests,
        share: &Share,
        repo: &Repo,
    ) -> Result<GithubCredentials> {
        crate::gh_auth::refused();
        let (now, creds) = pulls.merge_repository(&share.name).await?;
        if (&now.host, &now.slug, &now.path) != (&repo.host, &repo.slug, &repo.path) {
            bail!("the folder is linked to another repository now");
        }
        Ok(creds)
    }

    pub(super) async fn record_pull_update(
        wt: &Worktree,
        number: u64,
        original: &str,
        commit: &str,
    ) -> Result<()> {
        let record = serde_json::to_string(&Updated {
            branch: wt.branch.clone(),
            signed: original.to_owned(),
            number,
            opening_timeouts: Updated::opening_timeouts(&wt.path, &wt.branch, original, commit)
                .await?,
        })?;
        wt.note_under(crate::worktree::PR_UPDATES_REF, commit, &record)
            .await?;
        wt.record_pull_commit(commit).await
    }

    pub(super) async fn adopt_pull_request(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        ask: &PullRequestAsk,
        takeover: &crate::pulls::PullTakeover,
    ) -> Result<(Opened, String)> {
        let (repo, _) = pulls.merge_repository(&share.name).await?;
        if !takeover.pull.in_repo(&repo.host, &repo.slug) {
            bail!("the pull request isn't in the folder's linked repository");
        }
        let number = takeover.pull.number;
        let status = pulls.status(&share.name, number).await?;
        let tip = status
            .head
            .context("GitHub didn't report this pull request's head")?;
        if tip.branch != ask.branch {
            bail!("the pull request isn't for this step's branch");
        }
        let opened = Opened {
            number,
            url: takeover.pull.url.clone(),
            state: status.state,
            existed: true,
            proof: false,
            description_note: None,
        };
        if opened.state == "OPEN" {
            self.send_progress(
                id,
                task_id,
                Progress {
                    pull: Some((&opened).into()),
                    ..pull_request_progress(&opened, "checking the signed work before taking over")
                },
            );
            if self
                .inspect_pull_head(pulls, id, share, &tip, &ask.commit)
                .await?
                .is_none()
            {
                bail!(
                    "the branch no longer contains the signed work; cannot adopt pull request #{number}"
                );
            }
            let note = takeover.note(&self.name);
            self.pull_progress(id, task_id, &opened, &note);
            if takeover.from != self.name
                && let Err(error) = pulls
                    .comment(
                        &share.name,
                        &tip.id,
                        &format!("Proofkin {} {note}.", self.name),
                    )
                    .await
            {
                let why = crate::redact::redact(&format!("{error:#}")).0;
                self.pull_progress(
                    id,
                    task_id,
                    &opened,
                    &format!("{note}; couldn't comment on GitHub: {why}"),
                );
            }
        } else if !matches!(opened.state.as_str(), "MERGED" | "CLOSED") {
            bail!("GitHub didn't report whether pull request #{number} is open");
        }
        Ok((opened, tip.commit))
    }

    pub(super) async fn inspect_pull_head(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        share: &Share,
        tip: &PullHead,
        signed: &str,
    ) -> Result<Option<String>> {
        let fetched = self
            .fetch_pull_branch(pulls, id, share, &tip.branch)
            .await?;
        if fetched.commit != tip.commit {
            bail!(
                "the fetched branch is at `{}`, not GitHub's reported head",
                fetched.commit
            );
        }
        crate::github::pull_head_author(&fetched.repo.path, signed, &fetched.commit).await
    }

    pub(super) async fn fetch_pull_branch(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        share: &Share,
        branch: &str,
    ) -> Result<FetchedPullBranch> {
        self.pull_update_access(id, share)?;
        let (repo, creds) = pulls.merge_repository(&share.name).await?;
        if repo.path.canonicalize()? != share.path.canonicalize()? {
            bail!("the linked clone isn't the shared folder");
        }
        let commit = creds.fetch_pr_branch(&repo, branch).await?;
        Ok(FetchedPullBranch {
            repo,
            creds,
            commit,
        })
    }

    /// Merges the pull request's current base into a review or CI-fix round's worktree when
    /// the head lacks some of it, so the round works on and checks what CI builds. A base
    /// that conflicts is left to the conflict update.
    /// Returns the provisional merge and the fetched base commit, even without a merge.
    pub(super) async fn merge_pull_base_at(
        repo: &Repo,
        creds: &GithubCredentials,
        wt: &mut Worktree,
        base: Option<&str>,
    ) -> Result<(Option<String>, Option<String>)> {
        let Some(base) = base else {
            return Ok((None, None));
        };
        let commit = creds.fetch_pr_branch(repo, base).await?;
        let subject = format!("Merge {base} into {}", wt.branch);
        let merged = wt.merge_base_first(&commit, &subject).await?;
        Ok((merged, Some(commit)))
    }

    /// Why the tests CI's `log` names plainly fail because of the pull request's change since
    /// `base`, the fetched base commit, if they do (see [`plainly_caused`]). It reads the
    /// change before the round's model runs.
    async fn ci_failure_caused(wt: &Worktree, base: &str, log: &str) -> Option<String> {
        const MAX_SOURCES: usize = 200;
        const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
        let (files, added) = match wt.pull_request_change(base).await {
            Ok(change) => change,
            Err(error) => {
                eprintln!("could not read the pull request's change: {error:#}");
                return None;
            }
        };
        let mut sources = Vec::new();
        for file in files
            .iter()
            .filter(|f| f.ends_with(".rs"))
            .take(MAX_SOURCES)
        {
            let path = wt.path.join(file);
            let small = tokio::fs::metadata(&path)
                .await
                .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_SOURCE_BYTES);
            if small && let Ok(text) = tokio::fs::read_to_string(&path).await {
                sources.push(text);
            }
        }
        plainly_caused(log, &files, &added, &sources)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn update_pull_branch(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        conflict: &Conflict,
        requested: bool,
        update_asked: bool,
        fetched: FetchedPullBranch,
        original: &str,
        signed: &Evidence,
        retry: &mut RetryRound,
        boss: &str,
        merger: Option<&str>,
        statuses: &mut PullStatuses<'_>,
    ) -> Option<String> {
        let FetchedPullBranch {
            repo,
            creds,
            commit: fetched,
        } = fetched;
        // Its requester's timeout leaves out the time this round takes (#1943).
        let _merging = MergingRound::start(self.pull_asks(id, task_id));
        let progress = |note: &str| self.pull_progress(id, task_id, opened, note);
        let base = &conflict.base;
        let target = format!("{base} at `{fetched}`");
        let branch = &conflict.branch;
        let short: String = fetched.chars().take(7).collect();
        // A requested update brings the base in for the boss's merge queue, without a conflict.
        let kind = if requested {
            "update"
        } else {
            "conflict update"
        };
        let round = format!("{kind} with {base} at `{short}`");
        retry.done = true;
        retry.model.limit = pulls.maintenance_model_limit();
        progress(&format!("{kind}: merging {target} into {branch}"));
        statuses
            .set(
                &conflict.head_commit,
                CommitStatus::Pending,
                &format!("Merging {base}"),
            )
            .await;
        let mut files = String::new();
        // A round whose merge needs a fix commit: the resolution's failed attempts.
        let mut merge_failures: Vec<String> = Vec::new();
        let mut based_on = conflict.head_commit.clone();
        // Whether the round pushed nothing but clean merges of the base.
        let mut only_merged = false;
        let mut attempt = async |first: bool, head: &mut String, rejected: &mut bool| {
            let request = (first && update_asked).then_some(RoundRequest::RetryUpdate);
            let _slot = self
                .take_round_slot(id, task_id, &share.name, &round, request)
                .await;
            // What it reports from now on names this round, as a model's attempt names its
            // own: a clean update that only merges and checks holds its peer's upgrade off by
            // it (#2898), and its checks are logged under it.
            self.start_log(id, task_id, Some(&round), None);
            let (access, active) = self.pull_update_access(id, share)?;
            let remote = creds.fetch_pr_branch(&repo, branch).await?;
            if remote != *head {
                if crate::github::pull_head_author(&repo.path, original, &remote)
                    .await?
                    .is_none()
                {
                    bail!("the remote branch no longer contains the signed work");
                }
                let current = pulls.status(&share.name, opened.number).await?;
                if current.state != "OPEN"
                    || current.base.as_ref() != Some(base)
                    || !current.head.is_some_and(|now| {
                        now.id == conflict.id && now.branch == *branch && now.commit == remote
                    })
                {
                    return Ok(None);
                }
                *head = remote;
            }
            if !first {
                progress(&format!(
                    "{kind}: push rejected; merging {base} again on `{head}`"
                ));
                let model = retry.model;
                *retry = RetryRound::default();
                retry.model = model;
                retry.done = true;
                merge_failures.clear();
                files.clear();
            }
            let mut wt = Worktree::for_pull_request(
                &repo.path,
                &self.worktrees_dir.join(&share.name),
                branch,
                head,
            )
            .await?;
            wt.commit_as_owner(self.commit_author.as_deref(), &share.name)
                .await;
            let _workspace = self.workspaces.worktree(&wt.path, statuses.leftovers);
            let Some((merge, moved)) =
                merge_settling_claims(&wt, &fetched, original, opened.number).await?
            else {
                return Ok(None);
            };
            let moved_note = moved.as_ref().map(|moved| moved.summary(base));
            retry.pull_changes = wt.pull_proofkin_files(Some(&fetched), head).await?;
            files = conflicts_named(&merge.conflicts);
            let subject = format!("Merge {base} into {branch}");
            let round_checks = pull_round_checks(signed, &active, access, &[], &[]).0;
            let checks = merge_round_checks(round_checks, &active).0.join(", ");
            // The merge commit a fix commit was made on, when the merge needed one.
            let mut fixed_merge = None;
            let resolved;
            // The merge commit's message: with the AI trailers when the model resolved its
            // conflicts (#1208).
            let mut merge_message = subject.clone();
            let (tree, note, finished, unverified) = if merge.conflicts.is_empty() {
                let tree = settled_tree(&wt, &merge).await?;
                // The merge queue merges what CI tests next: check that it still builds.
                // Boxed, as the round's other large futures are: they share one stack in tests.
                let checked = if requested {
                    Some(
                        Box::pin(self.check_clean_merge(
                            id,
                            task_id,
                            access,
                            &active,
                            &wt,
                            signed,
                            &fetched,
                            None,
                            retry,
                            pulls.maintenance_check_timeout(),
                            MergeTimeout::Stop,
                        ))
                        .await?,
                    )
                } else {
                    None
                };
                let (unverified, ran, left) = match checked {
                    Some(checked) if !checked.changed.is_empty() => {
                        bail!(
                            "the checks changed {} in the merge",
                            conflicts_named(&checked.changed)
                        );
                    }
                    Some(checked) => (checked.unverified, checked.ran, checked.left),
                    None => (None, None, None),
                };
                // What it checked goes before the fix commit's words; what it left to CI,
                // which a fix commit's round says itself, only with a clean merge's.
                resolved = match &ran {
                    Some(ran) => format!("Merged {target} into {branch} cleanly and pushed. {ran}"),
                    None => format!("Merged {target} into {branch} cleanly and pushed."),
                };
                let words = |merged: &str| {
                    let mut words = match &ran {
                        Some(ran) => format!("{merged} {ran}"),
                        None => merged.to_owned(),
                    };
                    if let Some(left) = &left {
                        words += &format!(" {left}");
                    }
                    words
                };
                if moved.is_some() {
                    (
                        tree,
                        words(&format!("Merged {target} into {branch} and pushed.")),
                        format!("Merged {base}; claims moved to a file of their own"),
                        unverified,
                    )
                } else {
                    (
                        tree,
                        words(&format!(
                            "Merged {target} into {branch} cleanly and pushed."
                        )),
                        format!("Merged {base} cleanly"),
                        unverified,
                    )
                }
            } else {
                let paths = merge.conflicts.join(", ");
                let mut pending = format!("Merging {base}: resolving conflicts in {paths}");
                if !checks.is_empty() {
                    pending += &format!(", then {checks}");
                }
                statuses.set(head, CommitStatus::Pending, &pending).await;
                let resolution = Box::pin(self.run_pull_task(
                    id,
                    task_id,
                    access,
                    &active,
                    &wt,
                    PullTask::Conflicts(&merge),
                    &round,
                    signed,
                    retry,
                    pulls.maintenance_check_timeout(),
                    None,
                ))
                .await?;
                merge_message = authorship::with_trailers(&subject, &resolution.ai);
                resolved =
                    format!("Merged {target} into {branch} and pushed after resolving {files}.");
                (
                    resolution.tree,
                    format!("{resolved} {}", resolution.details),
                    if checks.is_empty() {
                        format!("Merged {base}; conflicts resolved")
                    } else {
                        format!("Merged {base}; {checks} passed")
                    },
                    resolution.unverified,
                )
            };
            let (tree, mut note, finished) = match unverified {
                None => (tree, note, finished),
                Some(unverified) => {
                    // The merge commit keeps only the resolution; a fix commit on it may
                    // change any file, as a CI fix does.
                    let merge_commit = wt.commit_merge(&tree, &fetched, &merge_message).await?;
                    wt.continue_from(&merge_commit).await?;
                    merge_failures = std::mem::take(&mut retry.failures);
                    let fix = Box::pin(self.run_pull_task(
                        id,
                        task_id,
                        access,
                        &active,
                        &wt,
                        PullTask::Fix(base, &unverified),
                        &round,
                        signed,
                        retry,
                        pulls.maintenance_check_timeout(),
                        None,
                    ))
                    .await;
                    let fixed = match fix {
                        Ok(fixed) => fixed,
                        Err(error) if stopped_here(&error) => return Err(error),
                        Err(error) => {
                            let outside: Vec<String> = wt
                                .staged_changes()
                                .await
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|path| !merge.conflicts.contains(path))
                                .collect();
                            let changed = if outside.is_empty() {
                                "no files".to_owned()
                            } else {
                                conflicts_named(&outside)
                            };
                            let where_ = if merge.conflicts.is_empty() {
                                ""
                            } else {
                                " outside the conflicts"
                            };
                            bail!(
                                "the fix after the merge changed {changed}{where_}, and {error:#}"
                            );
                        }
                    };
                    let message = authorship::with_trailers(
                        &format!("Fix the merge of {base} into {branch}"),
                        &fixed.ai,
                    );
                    let commit = wt.commit_pull_changes(&fixed.tree, &message).await?;
                    let paths = wt
                        .pull_changed_files(&commit)
                        .await
                        .context("listing the files changed by the merge's fix commit")?;
                    const MAX_FILES: usize = 30;
                    let listed = paths.len().min(MAX_FILES);
                    let mut changed = conflicts_named(&paths[..listed]);
                    if paths.len() > listed {
                        changed += &format!(", and {} more", paths.len() - listed);
                    }
                    let why = merge_failures
                        .last()
                        .and_then(|why| why.lines().next())
                        .unwrap_or("its checks failed")
                        .trim()
                        .to_owned();
                    let reason = reason_words(fixed.ci_reason);
                    let short: String = commit.chars().take(7).collect();
                    fixed_merge = Some(merge_commit);
                    (
                        commit,
                        format!(
                            "{resolved} The merge alone didn't pass ({why}), so a fix commit \
                             follows it.\n\nFix commit `{short}` changed: {changed}. \
                             {reason}\n\n{}",
                            fixed.details
                        ),
                        fixed_merge_status(base, &fixed.passed),
                    )
                }
            };
            if let Some(moved) = moved_note {
                note += &format!("\n\n{moved}");
            }
            // After a fix commit, `tree` is that commit, made on the merge commit.
            let commit = if fixed_merge.is_some() {
                tree
            } else {
                wt.commit_merge(&tree, &fetched, &merge_message).await?
            };
            // The base may have moved on while the round ran: its latest commit goes in right
            // before the push too (#2804).
            let late = Box::pin(self.merge_base_before_push(
                id,
                task_id,
                Push::Strict(opened, original),
                access,
                &active,
                &mut wt,
                signed,
                (&repo, &creds),
                Some(base.as_str()),
                &commit,
                None,
                None,
                &mut retry.passed_trees,
                pulls.maintenance_check_timeout(),
            ))
            .await?;
            // Recheck, after the merge's checks, that the same branches and head still
            // conflict, or for a requested update that the head and base are still the same.
            // The push lease only protects the head, not a closed or retargeted pull request.
            let current = pulls.status(&share.name, opened.number).await?;
            let current_ok = if requested {
                current.state == "OPEN"
                    && current.base.as_deref() == Some(conflict.base.as_str())
                    && current.head.is_some_and(|now| {
                        now.id == conflict.id
                            && now.branch == conflict.branch
                            && now.commit == *head
                    })
            } else {
                current.conflict.is_some_and(|now| {
                    now.id == conflict.id
                        && now.base == conflict.base
                        && now.branch == conflict.branch
                        && now.head_commit == *head
                })
            };
            if !current_ok {
                return Ok(None);
            }
            self.pull_update_access(id, share)?;
            creds
                .push_pr_commit(
                    &repo,
                    branch,
                    head,
                    fixed_merge.as_deref(),
                    &commit,
                    late.commit.as_deref(),
                )
                .await
                .inspect_err(|error| {
                    self.log_failed_push(id, task_id, head, error);
                    let why = error.to_string();
                    *rejected = why.contains("non-fast-forward") || why.contains("stale info");
                })?;
            only_merged = merge.conflicts.is_empty()
                && moved.is_none()
                && fixed_merge.is_none()
                && !late.resolved;
            let commit = late.commit.unwrap_or(commit);
            self.log_push(id, task_id, &commit, branch);
            if let Some(late) = late.note {
                note += &format!("\n\n{late}");
            }
            let local = Self::record_pull_update(&wt, opened.number, original, &commit)
                .await
                .err();
            statuses
                .set(&commit, CommitStatus::Success, &finished)
                .await;
            Ok::<_, anyhow::Error>(Some((commit, note, local)))
        };
        let mut rejected = false;
        let mut result = Box::pin(attempt(true, &mut based_on, &mut rejected)).await;
        if rejected {
            result = Box::pin(attempt(false, &mut based_on, &mut rejected)).await;
        }
        if result
            .as_ref()
            .is_err_and(|error| retry.defer(error, pulls))
        {
            // The next try starts again from the merge, after the resolution's attempts.
            if !merge_failures.is_empty() {
                retry.failures = merge_failures;
            }
            return None;
        }
        let failures = std::mem::take(&mut retry.failures);
        let (head, note, report) = match result {
            Ok(Some((commit, note, local))) => {
                let report = match local {
                    Some(error) => format!("{note} Couldn't advance the local branch: {error:#}"),
                    None => note.clone(),
                };
                (Some(commit), note, report)
            }
            Ok(None) if requested => {
                self.pull_wait(
                    id,
                    task_id,
                    opened,
                    &format!(
                        "the branch already contains {target}, or its head moved; waiting for \
                         GitHub"
                    ),
                    Waiting::Github,
                );
                return None;
            }
            Ok(None) => {
                statuses
                    .set(
                        &based_on,
                        CommitStatus::Failure,
                        "Merge stopped: the reported conflict is out of date",
                    )
                    .await;
                self.pull_wait(
                    id,
                    task_id,
                    opened,
                    &format!(
                        "the reported conflict is out of date; waiting for GitHub (tried {target})"
                    ),
                    Waiting::Github,
                );
                return None;
            }
            Err(error) => {
                let where_ = if files.is_empty() {
                    String::new()
                } else {
                    format!(" in {files}")
                };
                let what = if files.is_empty() && requested {
                    format!("merging {base}")
                } else {
                    format!("conflicts with {base}{where_}")
                };
                statuses
                    .set(
                        &based_on,
                        CommitStatus::Failure,
                        &format!("Merge needs a person: {what}. {error:#}"),
                    )
                    .await;
                let note = if files.is_empty() && requested {
                    format!("merging {target} needs a person")
                } else {
                    format!("conflicts with {target}{where_}: they need resolving by hand")
                };
                let model_failed = failures.last().is_some_and(|why| why == MODEL_UNFINISHED);
                let (why, again) = conflict_round_why(&error, model_failed);
                let help = if again {
                    let boss = if crate::profile::name_ok(boss) {
                        boss
                    } else {
                        "<boss>"
                    };
                    format!(
                        "Another round can help: `proofkin pr retry {} --profile {boss}`, or \
                         **{TRY_ANOTHER_ROUND}** on the step's card.",
                        opened.number
                    )
                } else {
                    "Another round would give up the same way: resolve it by hand, then \
                     **Try again**."
                        .to_owned()
                };
                let note = format!("{note}. {why} {help}");
                let mut comment = note.clone();
                let fix_failures = !merge_failures.is_empty();
                for (index, failure) in merge_failures.iter().enumerate() {
                    comment += &format!("\n\nAttempt {}: {failure}.", index + 1);
                }
                let label = if fix_failures {
                    "Fix attempt"
                } else {
                    "Attempt"
                };
                for (index, failure) in failures.into_iter().enumerate() {
                    comment += &format!(
                        "

{label} {}: {failure}.",
                        index + 1
                    );
                }
                let limited = error.is::<RoundLimit>();
                if limited || error.is::<MachineStop>() {
                    let tries = if limited { "tries" } else { "machine tries" };
                    comment += &format!(
                        "

All three {tries} stopped. The last stopped because {}.",
                        crate::runs::one_line(&format!("{error:#}")),
                    );
                }
                (None, comment, note)
            }
        };
        retry.needs_person = head.is_none();
        let report = crate::redact::redact(&report).0;
        let mut basis = pull_work_basis(original, &based_on, head.as_deref(), merger);
        if head.is_none() {
            let boss = if crate::profile::name_ok(boss) {
                boss
            } else {
                "<boss>"
            };
            basis += &format!(
                "

Try again: `proofkin pr retry {} --profile {boss}`",
                opened.number
            );
        }
        let comment = crate::redact::redact(&format!("{note}\n\n{basis}")).0;
        let posted = match pulls.comment(&share.name, &conflict.id, &comment).await {
            Ok(()) => report,
            Err(error) => {
                let why = crate::redact::redact(&format!("{error:#}")).0;
                format!("{report}; couldn't comment on GitHub: {why}")
            }
        };
        // The round's report goes with the step's wait: for the merge's checks, or a person.
        let (wait, kind) = match &head {
            Some(commit) => (
                pushed_wait(commit, &format!("Merge {base} into {branch}")),
                Waiting::Github,
            ),
            None => (
                posted.lines().next().unwrap_or_default().to_owned(),
                Waiting::Person,
            ),
        };
        // A merge the boss's merge queue asked for that didn't conflict is an update (#2805).
        let round = if requested && files.is_empty() {
            let mut round = crate::retro::PullRound::update(head.is_some());
            round.only_merged = (head.clone().filter(|_| only_merged)).map(|to| {
                Box::new(crate::retro::OnlyMerged {
                    from: based_on.clone(),
                    to,
                })
            });
            round
        } else {
            crate::retro::PullRound::conflict(head.is_some())
        };
        self.pull_round_ended(id, task_id, opened, &wait, kind, &posted, round, None);
        head
    }

    /// Runs the step's own verify checks on a merge of the base without conflicts, which the
    /// boss's merge queue asked for (#2849, see [`update_round_checks`]): what CI tests next
    /// must still build. A check that fails runs again at `base`, the base commit merged in, on
    /// this worker: one that fails there too is this worker's failure, not the merge's, which
    /// the round reports and leaves to the pull request's CI. Returns the merge's failures for
    /// a fix commit, as a resolution whose checks failed does, and what the round says of its
    /// checks. With `LeaveToCi`, opening and review pushes leave a check changed that
    /// times out to the pull request's CI, as a review round's own checks do (#3365, #3833).
    /// `passed` is the commit `base` was merged into: when check changed passed on its tree in
    /// this round (`retry`) with the pull request's whole change ([`passed_on_change`]), it
    /// selects only from what the merge changed since.
    #[allow(clippy::too_many_arguments)]
    async fn check_clean_merge(
        &self,
        id: &EndpointId,
        task_id: u64,
        access: Access,
        share: &Share,
        wt: &Worktree,
        signed: &Evidence,
        base: &str,
        passed: Option<&str>,
        retry: &mut RetryRound,
        timeout: Duration,
        on_timeout: MergeTimeout,
    ) -> Result<CleanMergeChecks> {
        let timeouts_to_ci = matches!(on_timeout, MergeTimeout::LeaveToCi);
        let pull_request_ci = ci_runs_tests(share, &wt.path, &signed.left_to_ci);
        let (run, mut left) = update_round_checks(signed, share, access, pull_request_ci);
        let checks: Vec<(&String, Option<&String>)> = run
            .iter()
            .map(|name| {
                let command = Some(name)
                    .filter(|name| !crate::spec::is_built_in(name))
                    .and_then(|name| share.checks.get(name));
                (name, command)
            })
            .collect();
        if checks.is_empty() {
            return Ok(CleanMergeChecks {
                unverified: None,
                ran: None,
                left: merge_verifies_note(&left),
                changed: Vec::new(),
                timed_out: Vec::new(),
            });
        }
        let ctx = TaskContext::new(access, &wt.path);
        let passed = match passed {
            Some(commit) if passed_on_change(&wt.path, &retry.passed_trees, commit, base).await => {
                Some(commit)
            }
            _ => None,
        };
        let watch_load = !matches!(on_timeout, MergeTimeout::Stop);
        let loaded = watch_load.then(|| self.machine_busy()).flatten();
        let (mut results, notes) = self
            .run_task_checks(
                id,
                task_id,
                &ctx.workspace,
                &checks,
                (1, 1),
                timeout,
                None,
                Some(CheckBaseline {
                    share,
                    start: Some((base, Path::new(""))),
                    passed,
                    defer_to_ci: true,
                    pull_request_ci,
                    tests_in_ci: pull_request_ci,
                    timeouts_to_ci,
                    comparisons: &mut retry.check_comparisons,
                    caused: None,
                    limit_from_history: false,
                    message: None,
                }),
            )
            .await;
        if let Some((stopped, why)) = results
            .iter()
            .filter(|result| !result.timed_out_for_ci())
            .find_map(stopped_check)
            && !results
                .iter()
                .any(|r| r.blocks(true) && r.stop_reason().is_none())
        {
            let load = watch_load
                .then(|| self.check_load(stopped, loaded))
                .flatten();
            return Err(self.check_stop(None, wt, (stopped, why), load, retry).await);
        }
        let timed_out: Vec<_> = results
            .iter()
            .filter(|r| r.timed_out_for_ci())
            .cloned()
            .collect();
        // The merge is in the index: a check that formats files changes the workspace only.
        let changed = wt.unstaged_changes().await?;
        if changed.is_empty() && results.iter().any(crate::changed_tests::really_passed) {
            retry.passed_trees.push(PassedTree {
                from: base.to_owned(),
                tree: wt.resolution_tree().await?,
            });
        }
        let worker: Vec<String> = results
            .iter()
            .filter(|result| result.fails_anyway())
            .map(|result| result.name.clone())
            .collect();
        let short: String = base.chars().take(7).collect();
        let mut ran = merge_checked_note(&run, &mut results, &mut left);
        if !worker.is_empty() {
            let named = conflicts_named(&worker);
            let (verb, whose, it) = if worker.len() == 1 {
                ("fails", "its failure is", "it")
            } else {
                ("fail", "their failures are", "them")
            };
            ran += &format!(
                " {named} {verb} on this worker at `{short}` too, without the pull request's \
                 change, so {whose} this worker's, not the merge's: this round doesn't fix \
                 {it}, and the pull request's CI decides."
            );
            for note in notes.iter().filter(|note| {
                worker
                    .iter()
                    .any(|name| note.starts_with(&format!("{name} fails on this worker")))
            }) {
                ran += &format!(" {}", crate::runs::one_line(note));
            }
            for name in &worker {
                if !left.contains(name) {
                    left.push(name.clone());
                }
            }
        }
        if let Some(note) = timed_out_note(&timed_out) {
            ran += &format!(" {note}");
        }
        let unverified = if results.iter().any(|result| result.blocks(true)) {
            retry
                .failures
                .push(with_task_notes(failed_checks(&results, true), &notes));
            Some(UnverifiedMerge {
                checks: results
                    .into_iter()
                    .filter(|result| !result.fails_anyway())
                    .collect(),
                outside: Vec::new(),
                update: Some(UpdateChecks {
                    // The fix commit's round runs the others again, and says itself if it
                    // leaves one to CI once more.
                    left: left
                        .iter()
                        .filter(|name| worker.contains(name) || !run.contains(name))
                        .cloned()
                        .collect(),
                    run: run
                        .into_iter()
                        .filter(|name| !worker.contains(name))
                        .collect(),
                    base: base.to_owned(),
                }),
            })
        } else {
            None
        };
        Ok(CleanMergeChecks {
            unverified,
            ran: Some(ran),
            left: merge_verifies_note(&left),
            changed,
            timed_out,
        })
    }

    /// Carries the checked work onto `head`, which only clean merges of the base moved
    /// ([`only_base_merged`]), by a clean merge, and verifies that exact merge before leasing
    /// the new tip.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn review_on_new_head(
        &self,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        wt: &mut Worktree,
        signed: &Evidence,
        head: &str,
        kept: &KeptRound,
        loaded: &mut Option<String>,
        passed_trees: &mut Vec<PassedTree>,
        timeout: Duration,
    ) -> Result<Option<(String, Vec<CheckResult>)>> {
        let Some(commit) = kept.tip() else {
            return Ok(None);
        };
        let BaseMerge::Merged(merged) = wt
            .merge_base_into(head, commit, "Merge checked review changes")
            .await?
        else {
            return Ok(None);
        };
        let mut scratch = RetryRound::default();
        scratch.passed_trees.append(passed_trees);
        let checked = Box::pin(self.check_clean_merge(
            id,
            task_id,
            kept.access,
            share,
            wt,
            signed,
            head,
            Some(commit),
            &mut scratch,
            timeout,
            MergeTimeout::LeaveToCi,
        ))
        .await;
        *loaded = scratch.loaded;
        *passed_trees = scratch.passed_trees;
        let checked = checked?;
        Ok((checked.unverified.is_none() && checked.changed.is_empty())
            .then_some((merged, checked.timed_out)))
    }

    /// Merges the latest commit of the pull request's `base` branch into `on`, the commit a
    /// round, or the step opening the pull request, is about to push, in `wt` (#2804): CI
    /// then builds what the merge queue merges. A clean merge runs the step's own verify
    /// checks, as an update round's does (#2849): one that fails at the base on this worker
    /// too is reported, not fixed. A round (`push`: its pull request and the step's original
    /// commit) resolves a merge that conflicts before its push, as its conflict round would
    /// ([`Self::resolve_base_before_push`], #2973), so it pushes once. The push leaves the base
    /// out when the merge conflicts in the step opening the pull request, or a round can't
    /// resolve it (the step's conflict round merges it next), or in a lessons repair's round,
    /// which leaves its base to the boss (#2816), when a round's check fails because of it
    /// or changes the merge's files, when CI failed on the base's latest commit, or when it
    /// can't be fetched or merged; the round's report says so. The update with main's fix has
    /// nothing else to push: that conflict or failed CI stops it ([`MainNotReady`]), and its
    /// head goes on waiting. The merge an earlier try made
    /// on `on` (`earlier`) goes on while the base is still at the commit it merged. A machine
    /// stop of a clean merge's checks stops the try. On opening and on review pushes, a check
    /// changed that times out is left to test CI instead (#3365, #3833). A merge into a tree of
    /// `passed_trees` ([`RetryRound::passed_trees`]) has it select from what the merge changed.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn merge_base_before_push(
        &self,
        id: &EndpointId,
        task_id: u64,
        push: Push<'_>,
        access: Access,
        share: &Share,
        wt: &mut Worktree,
        signed: &Evidence,
        (repo, creds): (&Repo, &GithubCredentials),
        base: Option<&str>,
        on: &str,
        earlier: Option<LateMerge>,
        comments: Option<&CiComments>,
        passed_trees: &mut Vec<PassedTree>,
        timeout: Duration,
    ) -> Result<LateMerge> {
        let Some(base) = base else {
            return Ok(LateMerge::default());
        };
        let main_fix = matches!(push, Push::MainFix(..));
        let on_timeout = match &push {
            Push::Opening(..) | Push::Review(..) => MergeTimeout::LeaveToCi,
            Push::Ci(..) | Push::MainFix(..) => MergeTimeout::WaitForLoad,
            Push::Strict(..) => MergeTimeout::Stop,
        };
        let (opened, loaded, ci_timeout) = match push {
            Push::Opening(load) => (None, Some(load), None),
            Push::Review(pr, original, load) => (Some((pr, original)), Some(load), None),
            Push::Ci(pr, original, load, timed_out)
            | Push::MainFix(pr, original, load, timed_out) => {
                (Some((pr, original)), Some(load), Some(timed_out))
            }
            Push::Strict(pr, original) => (Some((pr, original)), None, None),
        };
        let left_out = |why: String| LateMerge {
            commit: None,
            note: Some(why),
            base: None,
            timed_out: Vec::new(),
            resolved: false,
        };
        let unread = |error: anyhow::Error| {
            left_out(format!(
                "Couldn't read {base}'s latest commit right before the push, so the push \
                 leaves out what {base} has since: {}",
                crate::runs::one_line(&format!("{error:#}"))
            ))
        };
        let mut fetched = match creds.fetch_pr_branch(repo, base).await {
            Ok(fetched) => fetched,
            Err(error) => return Ok(unread(error)),
        };
        if let Some(earlier) = earlier
            && earlier.commit.is_some()
            && earlier.base.as_deref() == Some(fetched.as_str())
        {
            return Ok(earlier);
        }
        let subject = format!("Merge {base} into {}", wt.branch);
        // A round has its slot already; the step opening its pull request takes one, and then
        // merges the base's latest commit again if it moved on while it waited.
        let mut slot = None;
        let (merged, short) = loop {
            let short: String = fetched.chars().take(7).collect();
            // A round's merge that conflicts: the files, for its model to resolve once the
            // base's CI is known.
            let merged = match wt.merge_base_into(on, &fetched, &subject).await {
                Ok(BaseMerge::Has) => return Ok(LateMerge::default()),
                Ok(BaseMerge::Merged(merged)) => Ok(merged),
                Ok(BaseMerge::Conflicts(files)) => match opened {
                    Some(_)
                        if comments.is_some_and(|limits| {
                            limits.wait() || files.iter().any(|file| limits.protects(file))
                        }) =>
                    {
                        return Ok(left_out(format!(
                            "A comment prevents resolving the merge conflicts in {}.",
                            conflicts_named(&files)
                        )));
                    }
                    // A lessons repair's rules check only its round's change: it leaves its
                    // base to the boss (#2816), and its model never resolves the base.
                    Some(_) if self.lessons_repair(id, task_id).is_some() => {
                        return Ok(left_out(format!(
                            "{base} moved on to `{short}`, and merging it conflicts in {}: a \
                             lessons repair leaves its base to the boss, so the push leaves it \
                             out.",
                            conflicts_named(&files)
                        )));
                    }
                    Some(_) if main_fix => {
                        return Err(MainNotReady::conflicts(&fetched, &files).into());
                    }
                    Some(opened) => Err((opened, files)),
                    None => {
                        return Ok(left_out(format!(
                            "{base} moved on to `{short}`, and merging it conflicts in {}: the \
                             push leaves it out, and the step's conflict round merges it next.",
                            conflicts_named(&files)
                        )));
                    }
                },
                Err(error) => {
                    let _ = wt.reset_to(on).await;
                    return Ok(left_out(format!(
                        "Couldn't merge {base} at `{short}` right before the push, so the push \
                         leaves it out: {}",
                        crate::runs::one_line(&format!("{error:#}"))
                    )));
                }
            };
            // Never a base commit whose CI failed, such as a failing main that Fix main first
            // holds: the push keeps the base it has. One whose CI can't be read, or hasn't
            // finished, is taken.
            if let Ok(crate::pulls::ChecksVerdict::Failed(check)) =
                creds.commit_checks(&repo.slug, &fetched).await
            {
                wt.reset_to(on).await?;
                if main_fix {
                    return Err(MainNotReady::failed(&fetched, &check).into());
                }
                let check = crate::runs::one_line(&check).replace('`', "'");
                return Ok(left_out(format!(
                    "{base} moved on to `{short}`, but CI's `{check}` failed there, so the push \
                     leaves it out and keeps the base it has."
                )));
            }
            if opened.is_none() && slot.is_none() {
                slot = Some(
                    self.take_round_slot(id, task_id, &share.name, "merge before opening", None)
                        .await,
                );
                match creds.fetch_pr_branch(repo, base).await {
                    Ok(latest) if latest != fetched => {
                        fetched = latest;
                        continue;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        wt.reset_to(on).await?;
                        return Ok(unread(error));
                    }
                }
            }
            break (merged, short);
        };
        let merged = match merged {
            Ok(merged) => merged,
            Err((opened, files)) => {
                let (fetched, files) = (fetched.as_str(), files.as_slice());
                return on_heap(move || {
                    self.resolve_base_before_push(
                        id,
                        task_id,
                        opened,
                        access,
                        share,
                        wt,
                        signed,
                        (base, fetched),
                        on,
                        files,
                        timeout,
                        on_timeout,
                    )
                })
                .await;
            }
        };
        let checking = format!("merging {base} at `{short}` before the push: checking the merge");
        match opened {
            Some((opened, _)) => self.pull_progress(id, task_id, opened, &checking),
            None => self.send_progress(id, task_id, Progress::new(Phase::PullRequest, checking)),
        }
        // Comparisons and failures belong only to this merge, which can change on retry.
        let mut scratch = RetryRound::default();
        scratch.passed_trees.append(passed_trees);
        let checked = Box::pin(self.check_clean_merge(
            id,
            task_id,
            access,
            share,
            wt,
            signed,
            &fetched,
            Some(on),
            &mut scratch,
            timeout,
            on_timeout,
        ))
        .await;
        drop(slot);
        *passed_trees = scratch.passed_trees;
        if let Some(load) = loaded {
            *load = scratch.loaded;
        }
        if let Some(timed_out) = ci_timeout {
            *timed_out = scratch.check_timeout;
        }
        let checked = checked?;
        if opened.is_none()
            && let Some(failed) = &checked.unverified
        {
            return Err(WorkFailed::hold(anyhow!(
                "before opening the pull request, {}",
                failed_checks(&failed.checks, true)
            )));
        }
        if !checked.changed.is_empty() {
            wt.reset_to(on).await?;
            return Ok(left_out(format!(
                "{base} moved on to `{short}`, but the checks changed {} with it merged, so \
                 what they checked isn't the merge: the push leaves it out.",
                conflicts_named(&checked.changed)
            )));
        }
        if let Some(unverified) = checked.unverified {
            wt.reset_to(on).await?;
            let failed: Vec<String> = unverified
                .checks
                .iter()
                .filter(|check| check.blocks(true))
                .map(|check| check.name.clone())
                .collect();
            return Ok(left_out(format!(
                "{base} moved on to `{short}`, but {} failed on this worker with it merged, so \
                 the push leaves it out: an update round merges it and fixes that.",
                conflicts_named(&failed)
            )));
        }
        let mut note = format!("Merged {base} at `{short}` right before the push.");
        for words in [checked.ran, checked.left].into_iter().flatten() {
            note += &format!(" {words}");
        }
        Ok(LateMerge {
            commit: Some(merged),
            note: Some(note),
            base: Some(fetched),
            timed_out: checked.timed_out,
            resolved: false,
        })
    }

    /// Resolves the conflicts in `files` of merging `fetched`, the latest commit of `base`,
    /// into `on`, the commit a round of pull request `opened` is about to push (#2973), as the
    /// step's conflict round resolves them ([`Self::update_pull_branch`]): claims both sides only
    /// added move to a file of their own, named for the step's `original` commit, and the
    /// round's model resolves the rest, with a conflict round's scope rules and checks. A merge
    /// that moving the claims settles runs the step's own checks, as a clean merge before the
    /// push does. The round then pushes the merge, once, as part of the same round. The push
    /// leaves the base out, and says why, when the model can't resolve them or may not change
    /// their files, or when the checks fail or change files, or the resolution changes other
    /// files: the step's conflict round merges it next. The worktree is at `on` then. A failed
    /// sign-in of the model's provider stops the round's try instead ([`SignInStop`], #4476), as
    /// it stops the round's own work. With
    /// `LeaveToCi`, a settled merge's checks leave a check changed that times out to the
    /// pull request's CI, as [`Self::merge_base_before_push`]'s do.
    #[allow(clippy::too_many_arguments)]
    async fn resolve_base_before_push(
        &self,
        id: &EndpointId,
        task_id: u64,
        (opened, original): (&Opened, &str),
        access: Access,
        share: &Share,
        wt: &mut Worktree,
        signed: &Evidence,
        (base, fetched): (&str, &str),
        on: &str,
        files: &[String],
        timeout: Duration,
        on_timeout: MergeTimeout,
    ) -> Result<LateMerge> {
        let short: String = fetched.chars().take(7).collect();
        let named = conflicts_named(files);
        let left_out = |why: &str| LateMerge {
            commit: None,
            note: Some(format!(
                "{base} moved on to `{short}`, and merging it conflicts in {named}. {why} The \
                 push leaves it out, and the step's conflict round merges it next."
            )),
            base: None,
            timed_out: Vec::new(),
            resolved: false,
        };
        self.pull_progress(
            id,
            task_id,
            opened,
            &format!("merging {base} at `{short}` before the push: resolving conflicts in {named}"),
        );
        // The round merges its base now (#1943), unless it is the conflict round, which does
        // already.
        let asks = self
            .pull_asks(id, task_id)
            .filter(|asks| !asks.merging.load(std::sync::atomic::Ordering::SeqCst));
        let _merging = MergingRound::start(asks);
        let round = format!("merge of {base} at `{short}` before the push");
        let subject = format!("Merge {base} into {}", wt.branch);
        // Its failures aren't the round's own: a resolution they stop is left out.
        let mut scratch = RetryRound::default();
        let failed = |checks: &[CheckResult]| {
            let failed: Vec<String> = checks
                .iter()
                .filter(|check| !check.passed)
                .map(|check| check.name.clone())
                .collect();
            conflicts_named(&failed)
        };
        let resolved = async {
            wt.reset_to(on).await?;
            let (merge, moved) = merge_settling_claims(wt, fetched, original, opened.number)
                .await?
                .context("Git found nothing to merge")?;
            let moved = moved.map(|moved| moved.summary(base));
            let (tree, message, done, timed_out) = if merge.conflicts.is_empty() {
                let tree = settled_tree(wt, &merge).await?;
                // Settled without a model, it is a clean merge: the step's own checks check
                // it, as they check one before the push.
                let held: &Worktree = wt;
                let retry = &mut scratch;
                let checked = on_heap(move || {
                    self.check_clean_merge(
                        id, task_id, access, share, held, signed, fetched, None, retry, timeout,
                        on_timeout,
                    )
                })
                .await?;
                if !checked.changed.is_empty() {
                    return Ok(Err(format!(
                        "With them settled, the checks changed {}, so what they checked isn't \
                         the merge.",
                        conflicts_named(&checked.changed)
                    )));
                }
                if let Some(unverified) = checked.unverified {
                    return Ok(Err(format!(
                        "With them settled, {} failed on this worker.",
                        failed(&unverified.checks)
                    )));
                }
                let mut done = format!("after settling its conflicts in {named}.");
                for words in [checked.ran, checked.left].into_iter().flatten() {
                    done += &format!(" {words}");
                }
                (tree, subject, done, checked.timed_out)
            } else {
                let conflicts = PullTask::Conflicts(&merge);
                scratch.pull_changes = wt.pull_proofkin_files(Some(fetched), on).await?;
                let held: &Worktree = wt;
                let round = round.as_str();
                let retry = &mut scratch;
                let resolution = on_heap(move || {
                    self.run_pull_task(
                        id, task_id, access, share, held, conflicts, round, signed, retry, timeout,
                        None,
                    )
                })
                .await?;
                if let Some(unverified) = resolution.unverified {
                    let why = if unverified.outside.is_empty() {
                        format!(
                            "With them resolved, {} failed on this worker.",
                            failed(&unverified.checks)
                        )
                    } else {
                        format!(
                            "The model's resolution also changed {}, outside the conflicts.",
                            conflicts_named(&unverified.outside)
                        )
                    };
                    return Ok(Err(why));
                }
                let message = authorship::with_trailers(&subject, &resolution.ai);
                let done = format!(
                    "after resolving its conflicts in {named}. {}",
                    resolution.details
                );
                (resolution.tree, message, done, Vec::new())
            };
            let commit = wt.commit_merge(&tree, fetched, &message).await?;
            wt.continue_from(&commit).await?;
            Ok::<_, anyhow::Error>(Ok((commit, done, moved, timed_out)))
        }
        .await;
        let (commit, done, moved, timed_out) = match resolved {
            Ok(Ok(resolved)) => resolved,
            Ok(Err(why)) => {
                wt.reset_to(on).await?;
                return Ok(left_out(&crate::redact::redact(&why).0));
            }
            // Its try waits for the sign-in: nothing was wrong with the conflicts (#4476).
            Err(error) if error.is::<SignInStop>() => {
                wt.reset_to(on).await?;
                return Err(error);
            }
            Err(error) => {
                wt.reset_to(on).await?;
                let why = if error.is::<OutsideConflicts>() {
                    conflict_round_why(&error, false).0
                } else {
                    let reason = crate::redact::redact(&format!("{error:#}")).0;
                    let reason = crate::plan::cut_text(&crate::runs::one_line(&reason), 300);
                    format!(
                        "This round couldn't resolve them: {}.",
                        reason.trim_end_matches('.')
                    )
                };
                return Ok(left_out(&why));
            }
        };
        let mut note = format!("Merged {base} at `{short}` right before the push, {done}");
        if let Some(moved) = moved {
            note += &format!(" {moved}");
        }
        Ok(LateMerge {
            commit: Some(commit),
            note: Some(note),
            base: Some(fetched.to_owned()),
            timed_out,
            resolved: true,
        })
    }

    /// What the try of a review round or CI fix fails with once `error` stopped the merge of its
    /// base before its push. When a failed sign-in did (#4476), the round's checked work `kept`
    /// waits for its next try here, and `wt` hands it on, if the step moves meanwhile, as it
    /// hands on work its model hadn't finished: from the commit that work was made on.
    pub(super) async fn keep_checked_work(
        &self,
        id: &EndpointId,
        task_id: u64,
        wt: &mut Worktree,
        kept: &KeptRound,
        error: anyhow::Error,
    ) -> anyhow::Error {
        let stop = match error.downcast::<SignInStop>() {
            Ok(stop) => stop,
            Err(error) => return error,
        };
        let Some(commit) = &kept.commit else {
            return stop.into();
        };
        let why = self.sign_in_failed_here(stop.provider);
        let to = self
            .pull_asks(id, task_id)
            .and_then(|asks| asks.keep_checked_round(&kept.head, kept.check.as_deref(), &why));
        let mut files = None;
        if let Some(to) = to {
            let from = kept.merged.as_deref().unwrap_or(&kept.head);
            match wt.hand_on_commit(to, from, commit).await {
                Ok(()) => files = left_count(wt, true).await,
                Err(error) => eprintln!(
                    "{}: could not hand on the checked work {commit}: {error:#}",
                    self.name
                ),
            }
        }
        SignInStop {
            provider: stop.provider,
            why: format!("{why}; the next try goes on with its checked work"),
            files,
        }
        .into()
    }

    /// "Copilot's sign-in failed on w1".
    fn sign_in_failed_here(&self, provider: Provider) -> String {
        let name = model_refusals::provider_name(provider);
        format!("{name}'s sign-in failed on {}", self.name)
    }

    /// Runs the folder's pull request checks on head `tip` merged with its `base` branch, in
    /// a repository without CI whose folder lets `boss` merge on them (#1153), and attaches
    /// their signed record to the pull request: the record, once they all passed; else why
    /// they didn't.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn check_without_ci(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        tip: &PullHead,
        base: Option<&str>,
        signed: &Evidence,
        boss: &str,
        leftovers: &workspace::Leftovers,
    ) -> Result<Evidence> {
        let base = base.context("GitHub didn't report the pull request's base branch")?;
        let _slot = self.take_slot(id, task_id, Some(&share.name)).await;
        let (access, active) = self.pull_update_access(id, share)?;
        let names = pull_round_checks(signed, &active, access, &[], &[]).0;
        let mut checks = Vec::new();
        // A merge's changes are its base's, so the merged head runs no `changed` check.
        let runs_here = |name: &&String| {
            name.as_str() != crate::spec::DEPS && name.as_str() != crate::spec::CHANGED
        };
        for name in names.iter().filter(runs_here) {
            if crate::spec::is_built_in(name) {
                checks.push((name, None));
            } else if access >= Access::Full
                && let Some(command) = active.checks.get(name)
            {
                checks.push((name, Some(command)));
            }
        }
        if checks.is_empty() {
            bail!("the folder has no pull request checks this agent may run");
        }
        let (repo, creds) = pulls.merge_repository(&share.name).await?;
        if repo.path.canonicalize()? != share.path.canonicalize()? {
            bail!("the linked clone isn't the shared folder");
        }
        let mut wt = Worktree::for_pull_request(
            &repo.path,
            &self.worktrees_dir.join(&share.name),
            &tip.branch,
            &tip.commit,
        )
        .await?;
        let _workspace = self.workspaces.worktree(&wt.path, leftovers);
        let (merged, fetched) =
            Self::merge_pull_base_at(&repo, &creds, &mut wt, Some(base)).await?;
        let fetched = fetched.context("the base branch wasn't fetched")?;
        if merged.is_none() && !wt.contains(&fetched).await? {
            bail!("it conflicts with {base}");
        }
        let ctx = TaskContext::new(access, &wt.path);
        let timeout = pulls.maintenance_check_timeout();
        let (mut results, _) = self
            .run_task_checks(
                id,
                task_id,
                &ctx.workspace,
                &checks,
                (1, 1),
                timeout,
                None,
                None,
            )
            .await;
        if let Some(why) = results.iter().find_map(CheckResult::stop_reason) {
            bail!("{why}");
        }
        let failed: Vec<String> = results
            .iter()
            .filter(|result| !result.passed)
            .map(|result| result.line(false))
            .collect();
        if !failed.is_empty() {
            bail!("{}", failed.join(", "));
        }
        // Their output stays here: the record goes to GitHub.
        for result in &mut results {
            result.output.clear();
        }
        let mut record = Evidence::new(
            EvidenceKind::Task,
            &self.name,
            self.endpoint.id(),
            *id,
            task_id,
        );
        record.share = Some(share.name.clone());
        record.attempts = 1;
        record.checks = results;
        record.git = Some(GitCommit {
            branch: tip.branch.clone(),
            base: fetched,
            commit: Some(tip.commit.clone()),
            files: Vec::new(),
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        let text = format!(
            "This repository has no CI, and its folder lets {boss}, the Proofkin boss, merge \
             it on {}.",
            crate::pulls::checks_without_ci(&record, &self.name)
        );
        let record = record.sign(&text, self.endpoint.secret_key());
        let json = serde_json::to_string_pretty(&record)?;
        let body = format!(
            "{text}\n\n<details><summary>Their signed record</summary>\n\n```json\n{json}\n```\n\n\
             </details>\n\n{}{} -->",
            crate::pulls::WITHOUT_CI_MARKER,
            tip.commit
        );
        pulls
            .comment(&share.name, &tip.id, &body)
            .await
            .context("attaching the checks' signed record to the pull request")?;
        Ok(record)
    }

    pub(super) fn pull_update_access(
        &self,
        id: &EndpointId,
        share: &Share,
    ) -> Result<(Access, Share)> {
        let trust = self.trust.lock().unwrap();
        let granted = trust
            .get(id)
            .filter(|peer| peer.can_delegate && peer.shares.contains(&share.name))
            .context("the requester no longer has access to the folder")?;
        let active = self
            .shares
            .lock()
            .unwrap()
            .get(&share.name)
            .cloned()
            .filter(|s| s.path == share.path && s.worktrees && s.pull_requests)
            .context("the folder no longer takes pull request steps")?;
        let access = effective_access(granted.access, active.max_access);
        if access < Access::WorkspaceWrite {
            bail!("the requester no longer has edit access to the folder");
        }
        Ok((access, active))
    }

    /// A timeout on a loaded machine waits without spending a try ([`RetryRound::loaded`]).
    /// A review round or CI fix (`here`) keeps the model's work and answer; the first push
    /// already has its signed commit, so it only needs to retry the merge. A round revised
    /// for new comments keeps its edits after any timeout for the next try's model.
    async fn check_stop(
        &self,
        here: Option<&PullAsks>,
        wt: &Worktree,
        (stopped, why): (&CheckResult, String),
        loaded: Option<String>,
        retry: &mut RetryRound,
    ) -> anyhow::Error {
        retry.check_timeout = stopped.timed_out();
        if let Some(load) = loaded {
            let next = if let Some(here) = here {
                if left_count(wt, true).await == Some(0) {
                    "the next try starts over"
                } else {
                    here.keep_round(&why);
                    "the next try checks the same work again, without running the model"
                }
            } else {
                "the next try checks the merge again"
            };
            retry.loaded = Some(load.clone());
            return MachineStop(format!(
                "{why} while the machine was loaded ({load}); {next}"
            ))
            .into();
        }
        if let Some(here) = here
            && (retry.ci_comments_changed() || !retry.review.continued.is_empty())
        {
            // The earlier work is now only edits in this worktree.
            here.round_answered(None);
            let files = left_count(wt, true).await;
            return MachineStop(kept_for_next_try(Some(here), &why, files)).into();
        }
        MachineStop(why).into()
    }

    /// The `.proofkin/` files a round may change in `workspace`, which its model and the work an
    /// earlier try or peer kept for it both keep to: those its pull request changes
    /// (`pull_changes`), a lessons repair's file, and those the owner granted this round
    /// (`allow`), which are also listed apart.
    pub(super) fn round_files(
        &self,
        id: &EndpointId,
        task_id: u64,
        workspace: &Workspace,
        pull_changes: &[String],
        allow: &[String],
    ) -> Result<(Vec<String>, Vec<String>)> {
        let mut changes: Vec<String> = pull_changes
            .iter()
            .filter_map(|path| {
                // Git paths are literal: never grant a different, normalized name.
                let file = workspace.round_grant(path).ok()?;
                (file == *path && !file.contains('\u{fffd}')).then_some(file)
            })
            .collect();
        if let Some(lessons) = self.lessons_repair(id, task_id)
            && !changes.contains(&lessons.file)
        {
            changes.push(lessons.file);
        }
        if !allow.is_empty() && !self.owns_peer(id) {
            bail!("only the folder owner's own agent may grant files to a review round");
        }
        let mut granted = Vec::new();
        for path in allow {
            let file = workspace
                .round_grant(path)
                .map_err(|why| anyhow!("{why}"))?;
            if !changes.contains(&file) {
                changes.push(file.clone());
            }
            granted.push(file);
        }
        Ok((changes, granted))
    }

    /// Runs a pull request round's model and checks in `wt` (see [`PullTask`]): its checked
    /// work, or why it has none. A review or CI-fix round goes on with what `handed` says the
    /// peer its step moved from handed on for it (#1600), applied in `wt` already: its checks
    /// run on that model's answer first, without running the model, or, when that model hadn't
    /// finished, this round's model goes on from what it changed. The round records its own
    /// model's answer while its checks run, for a move meanwhile. A CI-fix round saves CI's
    /// whole log of each of its failed checks, and the text files of the first one's run's
    /// small artifacts, in `wt` before its model starts (#1657, see
    /// [`crate::pulls::ci::save_logs`]).
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_pull_task(
        &self,
        id: &EndpointId,
        task_id: u64,
        access: Access,
        share: &Share,
        wt: &Worktree,
        work: PullTask<'_>,
        round: &str,
        signed: &Evidence,
        retry: &mut RetryRound,
        check_timeout: Duration,
        handed: Option<Handed>,
    ) -> Result<VerifiedPullTask> {
        let executor = self
            .executor
            .as_deref()
            .context("this agent serves no model provider")?;
        let provider = crate::pulls::rounds_run_on(signed.provider, &executor.providers())
            .context("this agent serves no model provider")?;
        let workspace = Workspace::new(&wt.path)?;
        let allow = match work {
            PullTask::Reviews(_, allow, _) => allow,
            _ => &[],
        };
        let (changes, granted) =
            self.round_files(id, task_id, &workspace, &retry.pull_changes, allow)?;
        let grants: Vec<String> = granted
            .iter()
            .map(|file| {
                let named = conflicts_named(std::slice::from_ref(file));
                format!("the owner let this round change {named}")
            })
            .collect();
        // Only a review round's answers need the record: other rounds run on older bridges too.
        // Its attempts share it: a later one goes on from work an earlier one was refused an
        // edit in, and may say it fixed the thread without trying that edit again.
        let refusals = if matches!(work, PullTask::Reviews(..)) {
            retry
                .review_refusals
                .get_or_insert_with(|| WriteRefusals::new(true))
                .clone()
        } else {
            WriteRefusals::new(false)
        };
        let workspace = workspace.with_changes(&changes).recording(&refusals);
        if let PullTask::Conflicts(merge) = work {
            for path in &merge.conflicts {
                if let Some(reason) = workspace.check_write(path) {
                    bail!("the model cannot change {path}: {reason}");
                }
            }
        }
        let ci_rustc = match work {
            PullTask::Ci(failures, ..) => failures
                .iter()
                .filter(|(check, log)| clippy_job(check, log))
                .chain(failures.iter())
                .find_map(|(_, log)| {
                    log.rustc
                        .as_deref()
                        .filter(|v| crate::toolchain::release(v))
                }),
            _ => None,
        };
        if let Some(version) = ci_rustc
            && let Some(asks) = self.pull_asks(id, task_id)
        {
            *asks.ci_rustc.lock().unwrap() = Some(version.into());
        }
        let worker_rustc = if ci_rustc.is_some() {
            match crate::toolchain::Versions::probe(&wt.path, "cargo", &[]).await {
                Some(tools) => tools.rustc,
                None => self.measured_rustc(share, signed),
            }
            .filter(|v| crate::toolchain::version(v))
        } else {
            None
        };
        let (failed, ci_logs): (Vec<&FailedCheck>, String) = match work {
            PullTask::Ci(failures, ..) => (
                failures.iter().map(|(check, _)| check).collect(),
                logs_text(failures),
            ),
            _ => (Vec::new(), String::new()),
        };
        let fix_logs = retry.main.for_fix(&ci_logs);
        let fix_logs = retry.flakes.for_fix(&fix_logs);
        let failed_names: Vec<&str> = failed.iter().map(|check| check.name.as_str()).collect();
        // Where the pull request's CI runs the checks, a review round or CI fix runs only the
        // tests it adds or changes (#1583), and a CI fix leaves the whole suite to CI (#2246).
        let in_ci = matches!(work, PullTask::Ci(..) | PullTask::Reviews(..))
            && crate::pulls::checks_run_in_ci(&wt.path, &signed.left_to_ci);
        // A CI fix whose every check failed on CI's claims gate alone fixes the claims (#2246).
        let claims_fix = match work {
            PullTask::Ci(failures, ..) => ClaimsFix::of(failures),
            _ => None,
        };
        // A CI fix leaves to CI the checks it runs whole, and those it ran faster than this
        // worker does.
        let (ci, why_left) = match work {
            PullTask::Ci(failures, ..) if access >= Access::Full => {
                let logs: Vec<&str> = failures.iter().map(|(_, log)| log.text.as_str()).collect();
                let in_ci = in_ci.then_some(logs.as_slice());
                round_ci_checks(share, &failed, in_ci, &retry.timed_out, worker_check_millis)
            }
            _ => (share.ci_checks.clone(), None),
        };
        let (mut names, left_to_ci) = pull_round_checks(signed, share, access, &failed_names, &ci);
        // A combined job like `CI / fmt-clippy` needn't have a namesake folder check, and the
        // folder's own can have another name than `clippy`.
        let lint = share.checks.get_key_value("clippy").or_else(|| {
            let lints = || share.checks.iter().filter(|(n, c)| runs_clippy(n, c));
            if lints().any(|(name, _)| names.contains(name)) {
                return None;
            }
            lints().find(|(name, _)| !ci.contains(name))
        });
        if let PullTask::Ci(failures, ..) = work
            && access >= Access::Full
            && let Some((name, command)) = lint
            && !names.iter().chain(&ci).any(|n| n == name)
            && failures.iter().any(|(check, log)| {
                log.rustc.as_deref().is_some_and(|ci| {
                    crate::toolchain::release(ci)
                        && (worker_rustc.as_deref() != Some(ci)
                            || Selection::of(command) != Selection::Default)
                }) && clippy_job(check, log)
            })
        {
            names.push(name.clone());
        }
        // A fix of the claims runs check changed and the claims gate, and leaves the rest to CI.
        let (names, left_to_ci, why_left) = match &claims_fix {
            Some(_) => {
                let (names, left) = claims_fix_checks(names, left_to_ci, access);
                (names, left, Some(CLAIMS_FIX_LEAVES.to_owned()))
            }
            None => (names, left_to_ci, why_left),
        };
        // A merge round pushes once the folder's lint checks accept the merge (#1319). A fix
        // commit after an update round's clean merge runs that round's checks (#2849).
        let merging = matches!(work, PullTask::Conflicts(_) | PullTask::Fix(..));
        let update = match work {
            PullTask::Fix(_, merge) => merge.update.as_ref(),
            _ => None,
        };
        let (names, mut left_to_ci) = if let Some(update) = update {
            (update.run.clone(), update.left.clone())
        } else if merging {
            let (run, mut left) = merge_round_checks(names, share);
            left.extend(left_to_ci);
            (run, left)
        } else {
            (names, left_to_ci)
        };
        let merge_note = merge_round_note(&names, &left_to_ci).filter(|_| merging);
        // The folder's checks named like the failed CI checks, which the round runs whole.
        let mut broad: Vec<&str> = Vec::new();
        for name in failed_names
            .iter()
            .filter_map(|name| folder_check_for(share, name))
        {
            if names.iter().any(|n| n == name) && !broad.contains(&name) {
                broad.push(name);
            }
        }
        // A CI fix runs the tests CI's logs name first, before any check that runs them too.
        let failing_commands = if matches!(work, PullTask::Ci(..))
            && access >= Access::Full
            && claims_fix.is_none()
            && (!left_to_ci.is_empty() || !broad.is_empty())
        {
            if retry.failing_splits == 0 {
                failing_tests_check(&fix_logs, share, true)
                    .into_iter()
                    .collect()
            } else {
                failing_tests_batches(&fix_logs, share, retry.failing_splits)
            }
        } else {
            Vec::new()
        };
        let failing_names = failing_tests_names(share, &names, failing_commands.len());
        let mut checks = names
            .iter()
            .map(|name| {
                if name == crate::spec::DEPS && access < Access::Full {
                    bail!("check {name} needs full access");
                } else if crate::spec::is_built_in(name) {
                    Ok((name, None))
                } else if access < Access::Full {
                    bail!("check {name} needs full access");
                } else {
                    let command = share
                        .checks
                        .get(name)
                        .with_context(|| format!("check {name} is no longer available"))?;
                    Ok((name, Some(command)))
                }
            })
            .collect::<Result<Vec<_>>>()?;
        for (name, command) in failing_names.iter().zip(&failing_commands).rev() {
            checks.insert(0, (name, Some(command)));
        }
        let chosen_commands;
        if let PullTask::Ci(failures, ..) = work {
            (retry.rust, chosen_commands) = if ci_rustc.is_some() {
                on_heap(|| {
                    RustChecks::prepare(
                        failures,
                        &checks,
                        &wt.path,
                        worker_rustc.as_deref(),
                        || access >= Access::Full && self.controls.ci_rust_allowed(),
                        check_timeout,
                        |name, log| {
                            failing_names.iter().any(|n| n == name)
                                && !failing_tests(&log.text).cargo.is_empty()
                        },
                    )
                })
                .await
            } else {
                Default::default()
            };
            checks.retain(|(name, _)| !retry.rust.left.contains(name));
            for (name, command) in &mut checks {
                if let Some(chosen) = chosen_commands.get(*name) {
                    *command = Some(chosen);
                }
            }
            left_to_ci.extend_from_slice(&retry.rust.left);
        }
        let rust_note = retry.rust.note.clone();
        let rust_progress = if rust_note.is_empty() {
            String::new()
        } else {
            format!("; {rust_note}")
        };
        let ci_verifies = match work {
            PullTask::Ci(..) => ci_verifies_note(&left_to_ci, why_left.as_deref()),
            PullTask::Conflicts(_) | PullTask::Fix(..) => merge_verifies_note(&left_to_ci),
            PullTask::Reviews(..) => None,
        };
        // The round doesn't check whether the tests CI names fail without its fix when they
        // plainly fail because of the pull request's change.
        let caused = match work {
            PullTask::Ci(_, Some(why), _) => {
                let mut names = failing_names.clone();
                names.extend(broad.iter().map(|name| (*name).to_owned()));
                Some((names, why.to_owned()))
            }
            _ => None,
        };
        let mut ctx = TaskContext::new(access, &wt.path);
        ctx.sessions = self.task_sessions(id, task_id);
        ctx.requester = Some(*id);
        // What a fix of the claims's claims gate is judged against: the tests CI ran, and what
        // the gate finds where the round starts that CI didn't report, left to CI (#2246).
        let against = match &claims_fix {
            Some(fix) => {
                Some(Against::from_start(&wt.path, &wt.base, fix.runs.clone(), &fix.reported).await)
            }
            None => None,
        };
        // A round's model may run the round's checks, and tests it names (in a CI fix, those CI's
        // log names), through the checks tool while it works, outside its sandbox, which blocks
        // loopback and, on Windows, Git's sh.exe (#1768, #1940): only the round's checks after it
        // count.
        let mut offers = crate::checks_mcp::Offers::default();
        // Kept until the round ends, which removes it: the tool's runs count across its
        // attempts, so the budget it states is the round's.
        let mut round_runs = None;
        // What its claims gate is judged against, for the tool: kept until the round ends too.
        let mut claims_tests = None;
        // Why its model works without the tool, for the round's progress and result (#2781).
        let mut checks_tool = match &self.task_checks {
            None => Some(crate::checks_mcp::not_offered("no task-checks program")),
            Some(_) if access < Access::Full => Some(crate::checks_mcp::not_offered(
                "the round lacks full access",
            )),
            Some(_) if provider == Provider::Codex => {
                Some(crate::checks_mcp::not_offered("the provider is Codex"))
            }
            Some(_) => None,
        };
        // Why its server failed to start, which its result says too.
        let mut failed_start = None;
        // The round's checks its server left out, as it can't serve them, each with why (#3052).
        let mut tool_left_out = Vec::new();
        if let Some(program) = &self.task_checks
            && checks_tool.is_none()
        {
            // A fix of the claims's tool runs check changed from where the round started, and
            // the claims gate.
            let start = against.as_ref().map(|_| (wt.base.as_str(), Path::new("")));
            let root = self.worktrees_dir.join(&share.name);
            offers =
                crate::checks_mcp::Offers::full_access(start, &share.path, &root, &share.checks);
            // The commit its checks after the model compare with, where they have one (below).
            offers.step_base = match update {
                Some(update) => Some(update.base.clone()),
                None => matches!(work, PullTask::Ci(..) | PullTask::Reviews(..))
                    .then(|| wt.base.clone()),
            };
            if let Some(against) = &against {
                claims_tests
                    .insert(crate::checks_mcp::ClaimsTests::new(against)?)
                    .offer(&mut offers);
            }
            let commands: Vec<(String, String)> = checks
                .iter()
                .filter_map(|(name, command)| command.map(|c| ((*name).clone(), c.clone())))
                .collect();
            let program = crate::checks_mcp::own_program(program).await;
            let mut server =
                crate::checks_mcp::server(&program, &wt.path, &commands, None, &offers)?;
            round_runs
                .insert(crate::checks_mcp::TaskRuns::new()?)
                .count_in(&mut server)?;
            // A server that fails to start gives the model no tool: its prompt doesn't promise
            // one, and the round says why.
            if let Some(why) = crate::checks_mcp::probe(&server).await {
                eprintln!("{}: pull request round {task_id}: {why}", self.name);
                offers = crate::checks_mcp::Offers::default();
                claims_tests = None;
                drop(round_runs.take());
                failed_start = Some(why.clone());
                checks_tool = Some(why);
            } else {
                ctx.mcp.insert(crate::checks_mcp::SERVER.to_owned(), server);
                tool_left_out = crate::checks_mcp::left_out(&commands);
            }
        }
        if let Some(asks) = self.pull_asks(id, task_id) {
            asks.checks_tool.lock().unwrap().clone_from(&checks_tool);
        }
        // Tests added late must be named in a claim too, or the pull request's claims gate fails.
        let claims_offered = ctx.mcp.contains_key(crate::checks_mcp::SERVER)
            && checks.iter().any(|(name, command)| {
                name.as_str() == crate::pulls::CLAIMS_CHECK && command.is_some()
            });
        let guidance = crate::pulls::check_guidance(
            crate::pulls::has_claims_gate(&wt.path, &share.checks),
            claims_offered,
            in_ci,
        );
        // Its model's shell runs in the sandbox, as a step's does: what the tool runs there.
        let guidance = match crate::checks_mcp::sandbox_guidance(&offers) {
            Some(tool) => format!("{guidance} {tool}"),
            None => guidance,
        };
        // A lessons repair's model changes only its lessons (#2816).
        let guidance = match self.lessons_guidance(id, task_id) {
            Some(rules) => format!("{guidance} {rules}"),
            None => guidance,
        };
        // Said before the external content of the round's prompt, which nothing of ours follows.
        let docs_only = crate::evidence::DOCS_ONLY_GUIDANCE;
        let mut guidance = format!("{guidance}\n{docs_only}");
        let refusal = retry
            .refusal
            .as_ref()
            .filter(|_| matches!(work, PullTask::Ci(..) | PullTask::Reviews(..)));
        if refusal.is_some() {
            guidance += "\nAn earlier round's commit passed its checks, but GitHub refused its \
                         push, maybe for what is in it, such as a secret, a file that is too \
                         large or a workflow file. That commit isn't in this worktree. Do the \
                         work again without what GitHub refused: the end of this prompt has what \
                         it said.";
        }
        let failed_check;
        // Whether a review round's model is told to fix failed tests too (#4940).
        let mut fixes_ci = false;
        let (asked, action, label) = match work {
            PullTask::Conflicts(merge) => {
                let named = crate::boundary::wrap("git merge", &conflicts_named(&merge.conflicts));
                let mut ask = String::from(
                    "Resolve each of these conflicts, keeping both sides' intent. Change nothing \
                     else. If the merge breaks files without conflicts, leave them: a separate \
                     fix commit after the merge can change those. Do not commit or push.",
                );
                if let Some(note) = &merge_note {
                    ask += &format!(" {note}");
                }
                ask += &format!("\n\n{docs_only}");
                let prompt = crate::evidence::merge_prompt(&ask, &named);
                (
                    prompt,
                    "resolving pull request conflicts",
                    "merge resolution",
                )
            }
            PullTask::Fix(base, merge) => {
                let mut prompt = crate::pulls::maintenance::merge_fix_prompt(
                    base,
                    &merge.checks,
                    &merge.outside,
                    &guidance,
                );
                if let Some(note) = &merge_note {
                    prompt = format!("{}\n\n{note}", prompt.trim_end());
                }
                (prompt, "fixing what the merge broke", "merge fix")
            }
            PullTask::Ci(failures, ..) => {
                let names: Vec<String> = failed_names.iter().map(|&name| name.to_owned()).collect();
                failed_check = fixing_words(&names);
                // Its model can search CI's whole logs, and the first one's run's artifacts' text
                // files, saved in its checkout first (#1657).
                let logs: Vec<(&str, &CiLog)> = failures
                    .iter()
                    .map(|(check, log)| (check.name.as_str(), log))
                    .collect();
                let saved = crate::pulls::ci::save_logs(&wt.path, &logs)
                    .await
                    .context("saving CI's log and artifacts for the model")?;
                let shown: Vec<_> = failures
                    .iter()
                    .zip(&saved)
                    .map(|((check, log), saved)| (check, log, saved.as_slice()))
                    .collect();
                let mut guidance = ci_fix_guidance(&guidance, &fix_logs, &wt.path, &offers)
                    + &retry.flakes.guidance();
                // A later try has no edits to go on from if they no longer applied.
                if retry.ci_comments_changed() && left_count(wt, true).await != Some(0) {
                    guidance += "\nThe pull request's comments changed. Continue from the checked \
                                 edits in this worktree, revising them only as needed under the \
                                 current limits. Keep the fix if it already meets them.";
                }
                if !rust_note.is_empty() {
                    guidance += &format!(
                        "\n{rust_note}. Don't install or change toolchains yourself. \
                         Don't report a check left to CI as passed."
                    );
                }
                // A fix of the claims is told what CI's claims gate found, and its check.
                let prompt = match &claims_fix {
                    Some(fix) => crate::pulls::ci::claims_fix_prompt(
                        &shown,
                        fix,
                        &guidance,
                        &retry.comments,
                        claims_tests.is_some(),
                        checks
                            .iter()
                            .any(|(name, _)| name.as_str() == crate::spec::CHANGED),
                    ),
                    None => crate::pulls::ci::fix_prompt(
                        &shown,
                        &guidance,
                        &retry.main,
                        &retry.comments,
                    ),
                };
                (prompt, failed_check.as_str(), "CI fix")
            }
            PullTask::Reviews(threads, ..) => {
                let mut guidance = guidance;
                if let Some(update) = retry.review.continued.last() {
                    let positions: Vec<_> = threads
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| {
                            update
                                .changed
                                .iter()
                                .chain(&update.new)
                                .any(|n| n.id == t.id)
                        })
                        .map(|(i, _)| (i + 1).to_string())
                        .collect();
                    guidance += &format!(
                        "\nContinue from your edits in this worktree. New comments or threads \
                         arrived at list positions {} (counting from 1). Keep your other fixes, \
                         revise only as needed and return answers for the whole list, including \
                         your earlier work.",
                        positions.join(", ")
                    );
                }
                let ci = &retry.review_ci;
                let mut failed = None;
                if !ci.tests().is_empty() {
                    guidance = ci_fix_guidance(&guidance, &ci.fix_logs(), &wt.path, &offers);
                    // The prompt has what matters of each log without its file.
                    let saved = crate::pulls::ci::save_logs(&wt.path, &ci.logs()).await;
                    failed = ci.prompt(&saved.unwrap_or_default());
                    fixes_ci = true;
                    retry.review_ci.asked = true;
                }
                (
                    reviews::prompt(threads, &guidance, in_ci, failed),
                    "addressing pull request review comments",
                    "review changes",
                )
            }
        };
        let asked = match refusal {
            Some(why) => {
                let said = crate::boundary::wrap("GitHub refusal of the earlier push", why);
                format!("{}\n\n{said}", asked.trim_end())
            }
            None => asked,
        };
        let attempts = 2;
        let mut asked_checks: Vec<String> =
            checks.iter().map(|(name, _)| (*name).clone()).collect();
        if against.is_some() {
            asked_checks.push(CLAIMS_GATE.to_owned());
        }
        let mut task = LlmTask::new(provider, asked.clone())
            .in_share(&share.name)
            .with_checks(asked_checks, Some(attempts));
        task.changes = changes;
        task.write_refusals = Some(refusals.clone());
        let deps = checks
            .iter()
            .position(|(name, _)| name.as_str() == crate::spec::DEPS)
            .map(|i| checks.remove(i));
        let choice = crate::models::choice(&self.models.lock().unwrap(), provider);
        task.model = choice.pick(None)?;
        task.effort = choice.pick_effort(None)?;
        // A CI fix or review round runs on the model and effort its work picks among what this
        // agent offers, with its repository's `models:` over the policy, and on its model's
        // normal context window where the model has a long-context tier (#2269).
        let about = match work {
            PullTask::Ci(..) => Some(About::ci_fix(claims_fix.is_some())),
            PullTask::Reviews(threads, ..) => Some(About::review(
                threads.iter().map(|thread| thread.path.as_str()),
            )),
            PullTask::Conflicts(_) | PullTask::Fix(..) => None,
        };
        let picked = about.map(|about| self.round_pick(about, provider, &wt.path));
        if let Some(picked) = &picked {
            if let Some(model) = &picked.pick.model {
                task.model = choice.pick(Some(model))?;
            }
            task.effort = match &picked.pick.effort {
                Some(effort) => choice.pick_effort(Some(effort))?,
                None => None,
            };
            if let Some(context) = &picked.pick.context {
                task.context_window = Some(context.clone());
            }
        }
        let pinned = if let Some(deployed) = &self.deployed {
            deployed
                .admit(&task, false)
                .map_err(|(_, message)| anyhow!("{message}"))?;
            Some(deployed.current().map_err(|why| anyhow!("{why}"))?)
        } else {
            None
        };
        // A CI fix starts from a failing head, so the baseline only helps explain the failure.
        // An update round's fix commit leaves a check that fails at the base too to CI, as the
        // update round did (#2849).
        let defer_to_ci = matches!(work, PullTask::Reviews(..)) || update.is_some();
        let first = (1 + u32::try_from(retry.failures.len()).unwrap_or(attempts)).min(attempts);
        if let Some(failure) = retry.failures.last() {
            task.prompt = crate::evidence::resume_prompt(&asked, failure, None, &[], &[]);
        }
        // The work the peer the step moved from handed on for this round (#1600), or that this
        // peer's last try of it kept when the machine stopped it (#1677): without its model's
        // answer, this round's model goes on from what it changed.
        let mut handed = handed;
        let handed_note = handed.as_ref().map(|handed| match &handed.stopped {
            Some(why) => format!(" It went on with the work its last try kept when {why}."),
            None => format!(
                " It went on with the work {} handed on when the step moved here.",
                handed.from
            ),
        });
        if let Some(Handed {
            from,
            stopped,
            answer: None,
            changes,
        }) = &handed
        {
            let why = match stopped {
                Some(why) => format!(
                    "this round's last try stopped because {why}; what its model had changed is \
                     applied in your folder"
                ),
                None => format!(
                    "the step moved here from {from}, which stopped this round while its model \
                     worked; what it had changed is applied in your folder"
                ),
            };
            task.prompt =
                crate::evidence::resume_prompt(&asked, &why, changes.as_deref(), &[], &[]);
        }
        // Where a review round or CI fix records its model's answer, for a move (#1600), and
        // keeps its work for its next try when the machine stops it (#1677).
        let here = matches!(work, PullTask::Ci(..) | PullTask::Reviews(..))
            .then(|| self.pull_asks(id, task_id))
            .flatten();
        // A review round or CI fix counts the files its model changed when it times out: the
        // work its next run or try goes on from.
        let counts_files = matches!(work, PullTask::Ci(..) | PullTask::Reviews(..));
        // How far the last run got, when it timed out and the next run goes on (#1677).
        let mut resumed: Option<String> = None;
        // Why the last run ended, when its model stopped answering (#4360).
        let mut silent: Option<String> = None;
        // The running attempt's reporter, whose session a stop before the step's timeout ends.
        let current: std::sync::Mutex<Option<ActivityReporter>> = std::sync::Mutex::default();
        if !grants.is_empty()
            && let Some(asks) = self.pull_asks(id, task_id)
        {
            let mut notes = asks.round_grants.lock().unwrap();
            for grant in &grants {
                let note = crate::redact::redact(&format!("{round}: {grant}.")).0;
                if !notes.contains(&note) {
                    notes.push(note);
                }
            }
        }
        let running = async {
            for used in first..=attempts {
                if let Some(here) = &here {
                    here.round_answered(None);
                }
                // Each attempt of the round keeps its own activity log, and says first when
                // its model works without the checks tool (#2783).
                let log = self.start_log(id, task_id, Some(round), Some(used));
                if let Some(version) = ci_rustc {
                    log.set_ci_rustc(version, &rust_note);
                }
                if let Some(why) = &checks_tool {
                    log.push(EventKind::Tool, Some(false), why);
                }
                for note in &tool_left_out {
                    log.push(EventKind::Tool, Some(false), note);
                }
                let doing = match resumed.take() {
                    Some(resumed) => format!("the model is {action}, {resumed}"),
                    None => format!("the model is {action}"),
                };
                let text = match silent.take() {
                    Some(why) => format!("{round} · {why}; attempt {used} of {attempts} starts"),
                    None => format!("{round} · attempt {used} of {attempts}: {doing}"),
                };
                let mut progress = Progress {
                    attempt: Some(used),
                    attempts: Some(attempts),
                    ..Progress::new(Phase::Running, format!("{text}{rust_progress}"))
                };
                let copilot = provider == Provider::Copilot;
                let reporter = ActivityReporter::logging(log.clone());
                let reporter = if copilot {
                    reporter
                } else {
                    reporter.without_events()
                };
                self.report_sleeps_to(id, task_id, Some(reporter.clone()));
                *current.lock().unwrap() = Some(reporter.clone());
                let answered = handed.as_mut().and_then(|handed| {
                    let answer = handed.answer.take()?;
                    let whose = match &handed.stopped {
                        Some(_) => "its last try kept".to_owned(),
                        None => format!("{} handed on", handed.from),
                    };
                    Some((whose, answer))
                });
                // Its report says why this agent's model ran on what it did, if it ran.
                let picked = picked.as_ref().filter(|_| answered.is_none());
                let (ran, by) = if let Some((whose, answer)) = answered {
                    // Its checks run again on the work handed on, without the model.
                    self.send_progress(
                        id,
                        task_id,
                        Progress {
                            text: format!(
                                "{round} · attempt {used} of {attempts}: checking the work \
                                 {whose}, without running the model again{rust_progress}"
                            ),
                            ..progress.clone()
                        },
                    );
                    let by = answer.provider.unwrap_or(provider);
                    (Ran::new(answer.output, answer.model), by)
                } else {
                    for note in executor.notes(&task, &ctx) {
                        log.push(EventKind::Tool, Some(false), &note);
                    }
                    self.send_progress(id, task_id, progress.clone());
                    // Only Copilot reports what its model does.
                    let activity = copilot.then(|| reporter.clone());
                    let started = std::time::Instant::now();
                    let ran = loop {
                        let run = reporter.during_limited(
                            executor.execute_with_activity(&task, &ctx, Some(&reporter)),
                            |activity| {
                                self.send_progress(
                                    id,
                                    task_id,
                                    Progress {
                                        activity: Some(activity),
                                        ..progress.clone()
                                    },
                                );
                            },
                        );
                        // Its model ran for as long as a round may (#4664): what it changed is
                        // kept, and the round's next try goes on from it.
                        let waits = || reporter.waits_for_check();
                        let Some(ran) = retry.model.limited(waits, run).await else {
                            let here = here.as_deref();
                            let ran = retry.model.ran();
                            let step = (id, task_id, round);
                            let stop = (AT_LIMIT, ran);
                            return Err(self
                                .stopped_at_limit(step, wt, work, here, Some(&reporter), stop)
                                .await);
                        };
                        // A session that didn't answer after a sleep: the attempt starts over
                        // on what it left, without using a try (#4360).
                        let Err(error) = &ran else {
                            break ran;
                        };
                        if !reporter.starts_over(error) {
                            break ran;
                        }
                        self.workspaces.end_session(&wt.path);
                        let why = format!("{error:#}");
                        let changes = self.round_changes(wt, task_id).await;
                        let (checks, notes) = reporter.handoff();
                        task.prompt = crate::evidence::resume_prompt(
                            &task.prompt,
                            &why,
                            changes.as_deref(),
                            &checks,
                            &notes,
                        );
                        let text = super::tasks::started_over(&why, (used, attempts));
                        progress.text = format!("{round} · {text}{rust_progress}");
                        self.send_progress(
                            id,
                            task_id,
                            Progress {
                                activity: Some(reporter.summary()),
                                ..progress.clone()
                            },
                        );
                    };
                    // A session that stopped answering: what it left running goes before
                    // anything else works in its folder.
                    if let Err(error) = &ran
                        && error.is::<crate::llm::ModelSilent>()
                    {
                        self.workspaces.end_session(&wt.path);
                        silent = Some(format!("{error:#}"));
                    }
                    let ran = match ran {
                        Ok(ran) => {
                            if let Some(asks) = self.pull_asks(id, task_id) {
                                asks.signed_in_again(provider);
                            }
                            ran
                        }
                        // It failed for this machine, not for its work: it costs nothing, and
                        // its requester can run it on another peer (#4476).
                        Err(error)
                            if model_refusals::sign_in_failed(
                                provider,
                                &format!("{error:#}"),
                                None,
                                false,
                            ) =>
                        {
                            let files = left_count(wt, counts_files).await;
                            let why = self.sign_in_failed_here(provider);
                            let why = kept_for_next_try(here.as_deref(), &why, files);
                            return Err(SignInStop {
                                provider,
                                why,
                                files,
                            }
                            .into());
                        }
                        // Its work so far is kept (#1677): its next run goes on from it, or,
                        // with no attempts left, the round's next try.
                        Err(error)
                            if error.is::<crate::llm::ModelTimeout>()
                                || error.is::<tokio::time::error::Elapsed>() =>
                        {
                            let took = took_words(started.elapsed());
                            let files = left_count(wt, counts_files).await;
                            let why = format!("the model timed out after {took}");
                            if used == attempts {
                                let stop = kept_for_next_try(here.as_deref(), &why, files);
                                return Err(MachineStop(stop).into());
                            }
                            retry.failures.push(MODEL_UNFINISHED.to_owned());
                            resumed = Some(match files {
                                Some(0) => format!(
                                    "after its last run timed out after {took}, having changed \
                                     nothing"
                                ),
                                Some(n) => format!(
                                    "going on from its last run's {} (it timed out after {took})",
                                    files_words(n)
                                ),
                                None => format!(
                                    "going on from where its last run stopped (it timed out \
                                     after {took})"
                                ),
                            });
                            let changes = self.round_changes(wt, task_id).await;
                            let (checks, notes) = activity
                                .as_ref()
                                .map_or_else(Default::default, ActivityReporter::handoff);
                            task.prompt = crate::evidence::resume_prompt(
                                &asked,
                                &why,
                                changes.as_deref(),
                                &checks,
                                &notes,
                            );
                            continue;
                        }
                        // As a timeout does, it leaves its work to the round's next try (#4360).
                        Err(error) if used == attempts && error.is::<crate::llm::ModelSilent>() => {
                            let files = left_count(wt, counts_files).await;
                            let why = "the model session stopped answering";
                            let stop = kept_for_next_try(here.as_deref(), why, files);
                            return Err(MachineStop(stop).into());
                        }
                        Err(error) if used < attempts => {
                            retry.failures.push(MODEL_UNFINISHED.to_owned());
                            let changes = if activity.is_some() {
                                self.round_changes(wt, task_id).await
                            } else {
                                None
                            };
                            let (checks, notes) = activity
                                .as_ref()
                                .map_or_else(Default::default, ActivityReporter::handoff);
                            task.prompt = crate::evidence::resume_prompt(
                                &asked,
                                &format!("{error:#}"),
                                changes.as_deref(),
                                &checks,
                                &notes,
                            );
                            continue;
                        }
                        Err(error) => {
                            retry.failures.push(MODEL_UNFINISHED.to_owned());
                            return Err(error);
                        }
                    };
                    (ran, provider)
                };
                let ai = authorship::ai_trailers(by, ran.model.as_deref());
                // Only discard model edits. Changes during verification still fail the round.
                let staged = work.stage(wt, &workspace, Some(&retry.comments)).await?;
                let changed = staged.changed;
                if !staged.markers.is_empty() {
                    let named = markers_named(&staged.markers);
                    let why = format!("conflict markers are left in {named}");
                    retry.failures.push(why.clone());
                    if used == attempts {
                        bail!("{why}");
                    }
                    task.prompt = crate::evidence::markers_prompt(&asked, &named, false);
                    continue;
                }
                // The merge commit holds only the conflicts' resolution. Other changes wait
                // for a fix commit after it, which only checks can call for.
                if !staged.outside.is_empty() {
                    let named = conflicts_named(&staged.outside);
                    let why = format!(
                        "the merge resolution changed files other than the conflicts: {named}"
                    );
                    if checks.is_empty() {
                        retry.failures.push(why);
                        return Err(OutsideConflicts {
                            resolution: true,
                            files: staged.outside,
                        }
                        .into());
                    }
                    retry.failures.push(why);
                    return Ok(VerifiedPullTask {
                        tree: wt.resolution_tree().await?,
                        details: String::new(),
                        ci_reason: None,
                        answers: Vec::new(),
                        passed: Vec::new(),
                        unverified: Some(UnverifiedMerge {
                            checks: Vec::new(),
                            outside: staged.outside,
                            update: None,
                        }),
                        ai,
                    });
                }
                let answers = match work.answers(&ran.output, changed, &refusals, fixes_ci) {
                    Ok(answers) => answers,
                    // Don't ask for an edit to a failure the newer base may already fix.
                    Err(error)
                        if error.is::<NoCiChange>()
                            && (retry.comments.holds()
                                || matches!(work, PullTask::Ci(_, _, head) if head != wt.base)) =>
                    {
                        return Err(error);
                    }
                    Err(error) if used < attempts => {
                        retry.failures.push(format!("{error:#}"));
                        task.prompt = crate::evidence::resume_prompt(
                            &asked,
                            &format!("{error:#}"),
                            None,
                            &[],
                            &[],
                        );
                        continue;
                    }
                    Err(error) => {
                        retry.failures.push(format!("{error:#}"));
                        return Err(error);
                    }
                };
                // A refused edit left every thread open: none of the round's edits is kept.
                if changed
                    && matches!(work, PullTask::Reviews(..))
                    && answers.iter().all(|a| a.answer != Decision::Fixed)
                    && (!fixes_ci || answers.iter().any(|a| a.refusal.is_some()))
                {
                    wt.stage_pull_changes(&workspace, |_| true).await?;
                }
                // Look before even the deps check. If this early look fails, keep the
                // checked work for #1588 and require the authoritative read before push.
                if let PullTask::Reviews(threads, allow, Some(watch)) = work {
                    match watch.read(&share.name).await {
                        Ok((status, current)) if status.head.as_ref() == Some(watch.tip) => {
                            let changes = ThreadChanges::between(threads, &current);
                            if !changes.is_empty()
                                && retry.updates.review(&changes, allow.is_empty())
                            {
                                return Err(changes.into());
                            }
                            // A test that failed meanwhile runs before the push too (#4940).
                            if let Some(from) = &watch.ci {
                                let head = &watch.tip.commit;
                                // Those a stopped try or a revised round goes on from too.
                                let asked = retry.review_ci.asked;
                                let read = retry.review_ci.refresh(
                                    watch.pulls,
                                    &share.name,
                                    watch.number,
                                    head,
                                    &status,
                                    from,
                                    review_failures,
                                );
                                match read.await {
                                    // Nothing tells its edits for the tests from the others.
                                    Ok(true) if asked => {
                                        wt.stage_pull_changes(&workspace, |_| true).await?;
                                        retry.review_ci.asked = false;
                                        return Err(CiLimited.into());
                                    }
                                    Ok(_) => {}
                                    Err(error) => {
                                        let why =
                                            format!("Couldn't refresh failed tests: {error:#}");
                                        let why = crate::redact::redact(&why).0;
                                        log.push(EventKind::Tool, Some(false), &why);
                                    }
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(error) if Stop::of(&error).is_none() => return Err(error),
                        Err(error) => log.push(
                            EventKind::Tool,
                            Some(false),
                            &format!("Couldn't refresh reviews before checks: {error:#}"),
                        ),
                    }
                }
                // A move can hand on the model's answer (#1600), but not this worker's
                // policy records. In that case hand on just the work for another look.
                if let Some(here) = &here
                    && answers.iter().all(|answer| answer.refusal.is_none())
                {
                    here.round_answered(Some(Answer {
                        output: ran.output.clone(),
                        model: ran.model.clone(),
                        provider: Some(by),
                    }));
                }
                let mut tree = wt.resolution_tree().await?;
                // Whether the machine was loaded as the checks started (#3365).
                let loaded = here.as_ref().and_then(|_| self.machine_busy());
                let mut results = Vec::new();
                if let Some(deps) = &deps {
                    // The lockfile update is part of the tree to verify. Other checks
                    // must still leave that tree unchanged.
                    let checked_in: &Path = &ctx.workspace;
                    let deps = std::slice::from_ref(deps);
                    (results, _) = on_heap(move || {
                        self.run_task_checks(
                            id,
                            task_id,
                            checked_in,
                            deps,
                            (used, attempts),
                            check_timeout,
                            None,
                            None,
                        )
                    })
                    .await;
                    if results[0].passed {
                        let staged = work.stage(wt, &workspace, None).await?;
                        let updated = wt.resolution_tree().await?;
                        if !staged.markers.is_empty()
                            || !staged.outside.is_empty()
                            || wt.changed_outside_cargo_lock(&tree, &updated).await?
                        {
                            bail!("the deps check made changes other than updating Cargo.lock");
                        }
                        if tree != updated && retry.comments.protects("Cargo.lock") {
                            bail!("the deps check changed Cargo.lock against a comment's request");
                        }
                        tree = updated;
                    }
                }
                if let Some((stopped, why)) = results.iter().find_map(stopped_check) {
                    // A deps check that timed out on a loaded machine waits for it, as the
                    // other checks do below (#3365).
                    let here = here.as_deref();
                    let load = here.and_then(|_| self.check_load(stopped, loaded.clone()));
                    return Err(self.check_stop(here, wt, (stopped, why), load, retry).await);
                }
                // The failed tests a review round fixes run by name (#4940). One that still fails
                // in the last attempt doesn't keep the round's other fixes from its push. They run
                // without an edit too, as one may have failed since the model was asked, but not
                // where a refused edit discarded them all: that waits for a person.
                let mut named_results = Vec::new();
                if matches!(work, PullTask::Reviews(..)) {
                    retry.review_ci.remaining.clear();
                    let logs = with_named_failures(&retry.review_ci.fix_logs());
                    let changed = wt.changes_tree(&tree).await?;
                    let refused = answers.iter().any(|answer| answer.refusal.is_some());
                    let commands = if access >= Access::Full && (changed || !refused) {
                        failing_tests_batches(&logs, share, retry.failing_splits)
                    } else {
                        Vec::new()
                    };
                    let named = failing_tests_names(share, &names, commands.len());
                    named_results = self
                        .run_failed_tests(
                            (id, task_id),
                            &ctx.workspace,
                            retry.review_ci.tests(),
                            &named,
                            &commands,
                            (used, attempts),
                            check_timeout,
                        )
                        .await;
                    // A machine that stopped one stops the try, but a timeout counts as a failure.
                    if let Some((stopped, why)) = named_results
                        .iter()
                        .filter(|r| !r.timed_out())
                        .find_map(stopped_check)
                    {
                        let here = here.as_deref();
                        return Err(self.check_stop(here, wt, (stopped, why), None, retry).await);
                    }
                    let left = still_failing(retry.review_ci.tests(), &commands, &named_results);
                    let again = named_results
                        .iter()
                        .any(|r| !r.passed && r.stop_reason().is_none());
                    if used < attempts && again && !matches!(&left, Ok(left) if left.is_empty()) {
                        retry.failures.push(failed_checks(&named_results, false));
                        fixes_ci = true;
                        retry.review_ci.asked = true;
                        task.prompt = retry_prompt_with_ci(&asked, &named_results, false);
                        continue;
                    }
                    retry.review_ci.remaining = match left {
                        // There is nothing to push, so the round's answers still count.
                        Err(_) if !changed => retry.review_ci.tests().to_vec(),
                        left => left?,
                    };
                    retry.review_ci.note_run(&tree);
                }
                let is_ci = matches!(work, PullTask::Ci(..));
                let compares = is_ci || matches!(work, PullTask::Reviews(..)) || update.is_some();
                // An update round's fix compares with the base it merged in, from which check
                // changed selects the pull request's own tests.
                let start = Some((
                    update.map_or(wt.base.as_str(), |update| update.base.as_str()),
                    Path::new(""),
                ));
                // Check changed leaves a selection too large for this worker to the pull
                // request's CI only where that CI runs the folder's tests, and never in a CI
                // fix, for the reason below.
                let tests_in_ci = ci_runs_tests(share, &wt.path, &signed.left_to_ci);
                let reviews = matches!(work, PullTask::Reviews(..));
                let pull_request_ci = (reviews || update.is_some()) && tests_in_ci;
                // A review round leaves a check changed that times out to that CI, as a step
                // does (#2790, #3365): its push starts that CI, which decides. A CI fix doesn't:
                // it is judged by the tests CI named, and pushing it with them unrun here would
                // only send CI back what it failed; its next try leaves a folder check that
                // timed out to CI instead (#2246).
                let timeouts_to_ci = reviews && tests_in_ci;
                // The tests CI's log names run first: while they fail, the folder's check
                // named like the failed CI check, which runs them too, doesn't run.
                let failing_first = checks
                    .iter()
                    .take_while(|(name, _)| failing_names.contains(name))
                    .count();
                let (first, rest) = checks.split_at(failing_first);
                let checked_in: &Path = &ctx.workspace;
                let baseline = compares.then(|| CheckBaseline {
                    share,
                    start,
                    passed: None,
                    defer_to_ci,
                    pull_request_ci,
                    tests_in_ci,
                    timeouts_to_ci,
                    comparisons: &mut retry.check_comparisons,
                    caused: caused.clone(),
                    limit_from_history: is_ci,
                    message: None,
                });
                // On the heap: a round that resolves a base's conflicts before its push runs
                // this a few rounds deep, on one stack in tests (#2973).
                let (checked, mut notes) = on_heap(move || {
                    self.run_task_checks(
                        id,
                        task_id,
                        checked_in,
                        first,
                        (used, attempts),
                        check_timeout,
                        None,
                        baseline,
                    )
                })
                .await;
                let failing_failed = checked.iter().any(|r| r.blocks(defer_to_ci));
                let stopped = checked
                    .iter()
                    .any(|r| r.blocks(defer_to_ci) && r.stop_reason().is_some());
                results.extend(checked);
                let rest: Vec<_> = rest
                    .iter()
                    .filter(|(name, _)| !(failing_failed && broad.contains(&name.as_str())))
                    .copied()
                    .collect();
                if !stopped {
                    let checked_in: &Path = &ctx.workspace;
                    let rest = rest.as_slice();
                    let baseline = compares.then(|| CheckBaseline {
                        share,
                        start,
                        passed: None,
                        defer_to_ci,
                        pull_request_ci,
                        tests_in_ci,
                        timeouts_to_ci,
                        comparisons: &mut retry.check_comparisons,
                        caused: caused.clone(),
                        limit_from_history: is_ci,
                        message: None,
                    });
                    let (checked, more) = on_heap(move || {
                        self.run_task_checks(
                            id,
                            task_id,
                            checked_in,
                            rest,
                            (used, attempts),
                            check_timeout,
                            None,
                            baseline,
                        )
                    })
                    .await;
                    results.extend(checked);
                    notes.extend(more);
                    // A fix of the claims's claims gate, against the tests CI ran (#2246).
                    if let Some(against) = &against {
                        let gate = crate::pulls::claims::check(&wt.path, against, Some(&wt.base));
                        results.push(gate.await);
                    }
                }
                if let Some((stopped, why)) = results
                    .iter()
                    .filter(|r| r.blocks(defer_to_ci))
                    .find_map(stopped_check)
                {
                    // Its next try leaves a check of the folder that timed out to CI (#2246).
                    if is_ci {
                        note_timeouts(&mut retry.timed_out, &results, share);
                    }
                    let here = here.as_deref();
                    let load = here.and_then(|_| self.check_load(stopped, loaded.clone()));
                    if load.is_none()
                        && stopped.timed_out()
                        && failing_names.contains(&stopped.name)
                    {
                        retry.split_failing(&failing_names);
                    }
                    return Err(self.check_stop(here, wt, (stopped, why), load, retry).await);
                }
                // A CI fix is judged by CI's failing tests: a check that fails here only in
                // tests CI's own run passed is left to CI, as a warning (issue #1301).
                let waived = match work {
                    PullTask::Ci(_, _, head) => {
                        passed_in_ci(wt, head, &ci_logs, &failing_names, &results).await
                    }
                    _ => Vec::new(),
                };
                let blocks = |r: &CheckResult| {
                    r.blocks(defer_to_ci) && !waived.iter().any(|(name, _)| *name == r.name)
                };
                if results.iter().any(blocks) {
                    let why = with_task_notes(failed_checks(&results, defer_to_ci), &notes);
                    retry.failures.push(why.clone());
                    // Retrying the resolution can't fix a file outside the conflicts that the
                    // merge broke; a fix commit after the merge, which may change any file, can.
                    if matches!(work, PullTask::Conflicts(_)) {
                        if !work.stage(wt, &workspace, None).await?.outside.is_empty()
                            || wt.resolution_tree().await? != tree
                        {
                            bail!("the checks changed the {label}");
                        }
                        return Ok(VerifiedPullTask {
                            tree,
                            details: String::new(),
                            ci_reason: None,
                            answers: Vec::new(),
                            passed: Vec::new(),
                            unverified: Some(UnverifiedMerge {
                                checks: results,
                                outside: Vec::new(),
                                update: None,
                            }),
                            ai,
                        });
                    }
                    if used == attempts {
                        bail!("{why}");
                    }
                    task.prompt = retry_prompt_with_ci(&asked, &results, defer_to_ci);
                    continue;
                }
                let staged = work.stage(wt, &workspace, None).await?;
                if !staged.markers.is_empty()
                    || !staged.outside.is_empty()
                    || wt.resolution_tree().await? != tree
                {
                    bail!("the checks changed the {label}");
                }
                let model = ran.model.map_or_else(
                    || format!("{by} (model not reported)"),
                    |model| format!("{} ({by})", conflicts_named(&[model])),
                );
                let why = picked.map(RoundPick::words).unwrap_or_default();
                let mut details = format!("Model: {model}{why}.");
                for grant in &grants {
                    details += &format!(" Permission: {grant}.");
                }
                if !rust_note.is_empty() {
                    details += &format!(" {rust_note}.");
                }
                if let Some(note) = &handed_note {
                    details += note;
                }
                if let Some(why) = &failed_start {
                    details += &format!(" Its model worked without the checks tool ({why}).");
                }
                for note in &tool_left_out {
                    details += &format!(" The {note}.");
                }
                // A check changed that left its tests to the pull request's CI ran none: no pass.
                let unrun = changed_left_to_ci(&mut results, &mut Vec::new()).map(|left| left.why);
                let all_ran = || named_results.iter().chain(&results);
                let ran_checks: Vec<_> = all_ran().map(|r| r.name.clone()).collect();
                let passed: Vec<_> = all_ran()
                    .filter(|r| r.passed)
                    .map(|r| r.name.clone())
                    .collect();
                if task.checks.is_empty() && !rust_note.is_empty() && !left_to_ci.is_empty() {
                    details += " No checks ran locally.";
                } else if task.checks.is_empty() && named_results.is_empty() {
                    details += " No checks were requested.";
                } else if ran_checks.is_empty() {
                    details += " No checks ran locally.";
                } else if passed.len() == ran_checks.len() {
                    details += &format!(" Checks passed: {}.", conflicts_named(&passed));
                } else {
                    let passed = if passed.is_empty() {
                        "none".to_owned()
                    } else {
                        conflicts_named(&passed)
                    };
                    details += &format!(
                        " Checks run: {}; passed: {passed}.",
                        conflicts_named(&ran_checks)
                    );
                }
                if let Some(note) = &ci_verifies {
                    details += &format!(" {note}");
                }
                // None are left when CI cleared them during the round.
                if matches!(work, PullTask::Reviews(..)) && !retry.review_ci.tests().is_empty() {
                    let tests = conflicts_named(retry.review_ci.tests());
                    details += &format!(" Failed tests in CI: {tests}.");
                }
                // A round with changes says so once it pushed them: until then, the base merged
                // in or a later result in CI may change which tests still fail.
                if !retry.review_ci.remaining.is_empty() && !wt.changes_tree(&tree).await? {
                    let remaining = conflicts_named(&retry.review_ci.remaining);
                    details += &format!(" The round has no fix for {remaining}.");
                }
                for (check, tests) in &waived {
                    details += &format!(" {}", passed_in_ci_warning(check, tests));
                }
                // A check changed this review round left to the pull request's CI, after it
                // timed out here (#3365) or without running its tests (#4668): the round's
                // report and its replies say so.
                let mut answers = answers;
                if let Some(why) = &unrun {
                    details += &format!(" {why}");
                }
                let timed_out = timed_out_note(&results);
                if let Some(note) = &timed_out {
                    details += &format!(" {note}");
                }
                let unrun = unrun.map(|_| "`changed` left its tests to CI; CI decides.".to_owned());
                if let Some(note) = timed_out.or(unrun) {
                    for answer in answers.iter_mut().filter(|a| a.answer == Decision::Fixed) {
                        answer.reply = format!("{} {note}", answer.reply.trim_end());
                    }
                }
                let ci_reason = match work {
                    PullTask::Ci(..) | PullTask::Fix(..) => FailedCheck::fix_reason(&ran.output),
                    _ => None,
                };
                if results.iter().any(crate::changed_tests::really_passed) {
                    let from = update.map_or(&wt.base, |update| &update.base);
                    retry.passed_trees.push(PassedTree {
                        from: from.clone(),
                        tree: tree.clone(),
                    });
                }
                return Ok(VerifiedPullTask {
                    tree,
                    details: with_task_notes(details, &notes),
                    ci_reason,
                    answers,
                    passed,
                    unverified: None,
                    ai,
                });
            }
            unreachable!("both attempts return or retry")
        };
        let mut running = Box::pin(running);
        // Its step's `timeout=` never ends it without a word on what it changed (#4664).
        let guarded = async {
            tokio::select! {
                biased;
                done = &mut running => Ok(done),
                ran = self.near_timeout(id, task_id) => Err(ran),
            }
        };
        let ended = match pinned.and_then(|p| p.budgets.timeout_secs) {
            // In awake time: waking never ends a round for the time its machine slept.
            Some(limit) => crate::awake::timeout(Duration::from_secs(limit), guarded).await,
            None => Some(guarded.await),
        };
        drop(running);
        let done = match ended {
            Some(Ok(done)) => done,
            Some(Err(ran)) => {
                let here = here.as_deref();
                let reporter = current.into_inner().unwrap();
                let step = (id, task_id, round);
                let stop = (NEAR_TIMEOUT, ran);
                Err(self
                    .stopped_at_limit(step, wt, work, here, reporter.as_ref(), stop)
                    .await)
            }
            None => {
                let why = format!("the model's {label} task reached the agent's time limit");
                let files = left_count(wt, counts_files).await;
                Err(MachineStop(kept_for_next_try(here.as_deref(), &why, files)).into())
            }
        };
        // The step waits for its pull request now: its machine's sleeps are no attempt's, but
        // its timeout leaves them out all the same.
        self.report_sleeps_to(id, task_id, None);
        done
    }

    /// Ends a try of a round that a time limit stopped (#4664): `stop` says which and how long
    /// it ran ([`AT_LIMIT`] or [`NEAR_TIMEOUT`]). Its edits are kept for its next try, as those
    /// of any stopped try are, even if its step ends before this does. Its model's session gets
    /// to stop, and its files to be listed, in part of the time its step has left. Then its card
    /// and the feed say how long it ran and which files it had changed.
    async fn stopped_at_limit(
        &self,
        (id, task_id, round): (&EndpointId, u64, &str),
        wt: &Worktree,
        work: PullTask<'_>,
        here: Option<&PullAsks>,
        reporter: Option<&ActivityReporter>,
        (reached, ran): (&str, Duration),
    ) -> anyhow::Error {
        const NAMED: usize = 10;
        let mut why = format!("{reached}{}", took_words(ran));
        if let Some(here) = here {
            here.limit_round(&why);
        }
        let half_left = || self.step_left(id, task_id).map(|left| left / 2);
        if let Some(reporter) = reporter {
            match half_left() {
                Some(limit) => drop(reporter.stopped_within(limit).await),
                None => reporter.stopped().await,
            }
        }
        self.workspaces.end_session(&wt.path);
        let listed = async {
            match work {
                PullTask::Conflicts(merge) => wt.resolved_files(merge).await,
                PullTask::Ci(..) | PullTask::Fix(..) | PullTask::Reviews(..) => {
                    wt.left_files().await
                }
            }
        };
        let files = match half_left() {
            Some(limit) => crate::awake::timeout(limit, listed)
                .await
                .unwrap_or_else(|| Err(anyhow::anyhow!("its step has too little time left"))),
            None => listed.await,
        };
        let files = files
            .inspect_err(|error| {
                eprintln!(
                    "could not list what is left in {}: {error:#}",
                    wt.path.display()
                );
            })
            .ok();
        if let Some(files) = files.as_ref().filter(|files| !files.is_empty()) {
            let named = &files[..files.len().min(NAMED)];
            why += &format!(", having changed {}", conflicts_named(named));
            if files.len() > NAMED {
                why += &format!(" and {} more", files.len() - NAMED);
            }
        }
        let why = crate::redact::redact(&why).0;
        let count = files.map(|files| files.len());
        let text = kept_for_next_try(here, &why, count);
        if let Some(here) = here.filter(|_| count == Some(0)) {
            here.nothing_to_keep();
        }
        let said = format!("{round} · {text}");
        self.send_progress(
            id,
            task_id,
            Progress {
                notice: Some(said.clone()),
                ..Progress::new(Phase::Running, said)
            },
        );
        RoundLimit(text).into()
    }

    /// What `wt` changed so far, for the prompt of a model that goes on from it: none when
    /// that can't be read.
    async fn round_changes(&self, wt: &Worktree, task_id: u64) -> Option<String> {
        match wt.diff_stat().await {
            Ok(stat) => Some(stat),
            Err(error) => {
                eprintln!(
                    "{}: could not summarize the worktree for task {task_id}: {error:#}",
                    self.name
                );
                None
            }
        }
    }

    /// The model and effort a round about `about` runs on (#2269): its pick among what this
    /// agent offers `provider`'s tasks, as its accounts list them and its owner allows them,
    /// with the `models:` of the plan conventions of the repository checked out at `root`.
    fn round_pick(&self, about: About, provider: Provider, root: &Path) -> RoundPick {
        let models = self.models.lock().unwrap().clone();
        let offers = self.offers_for(Some(&[provider]));
        let member = crate::models::policy::Member {
            name: &self.name,
            models: &models,
            offers: &offers,
        };
        RoundPick::read(about, root, provider, member)
    }
}

/// How many files a review round's or CI fix's model changed in `wt` so far, as its work would
/// be handed on (#1677): none for another round (`counts` false), or when that can't be read.
async fn left_count(wt: &Worktree, counts: bool) -> Option<usize> {
    if !counts {
        return None;
    }
    match wt.left_files().await {
        Ok(files) => Some(files.len()),
        Err(error) => {
            eprintln!(
                "could not list what is left in {}: {error:#}",
                wt.path.display()
            );
            None
        }
    }
}

/// How long a model run that timed out took, in words, in the whole minutes (or, under a
/// minute, seconds) it reached: a run stopped at its 60-minute limit took 60 minutes, not the
/// 61 that [`crate::pulls::duration_words`], which rounds a wait up, would say.
fn took_words(took: Duration) -> String {
    let seconds = took.as_secs();
    let whole = if seconds < 60 {
        seconds
    } else {
        seconds - seconds % 60
    };
    crate::pulls::duration_words(Duration::from_secs(whole))
}

/// `n` changed files, in words.
fn files_words(n: usize) -> String {
    format!("{n} changed file{}", if n == 1 { "" } else { "s" })
}

/// Why the machine stopped a round's try (`why`), for the step's card, with how far it got
/// (#1677). A review round or CI fix (`here`) keeps what its model changed, `files` files, for
/// the round's next try, which goes on from it; the next try of a round that changed nothing,
/// or of a conflict round, starts over. Unknown `files` (none) keeps whatever is left.
fn kept_for_next_try(here: Option<&PullAsks>, why: &str, files: Option<usize>) -> String {
    match (here, files) {
        (_, Some(0)) => format!("{why}, having changed nothing; the next try starts over"),
        (Some(here), Some(n)) => {
            here.keep_round(why);
            format!("{why}; the next try goes on from its {}", files_words(n))
        }
        (Some(here), None) => {
            here.keep_round(why);
            format!("{why}; the next try goes on from what it changed")
        }
        (None, _) => format!("{why}; the next try starts over"),
    }
}

#[cfg(test)]
#[path = "../../tests/common/check_slots.rs"]
mod check_slots;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use iroh::SecretKey;

    use crate::agent::PullAsks;
    use crate::evidence::CHECK_TIMEOUT;
    use crate::pulls::maintenance::CommentUpdates;

    fn ci_share(ci_checks: &[&str]) -> Share {
        Share {
            name: "app".into(),
            path: PathBuf::from("app"),
            max_access: Access::Full,
            checks: [
                ("fmt", "cargo fmt --check"),
                ("clippy", "cargo clippy -- -D warnings"),
                ("test", "cargo test --locked"),
                ("claims", "python scripts/evidence.py"),
            ]
            .into_iter()
            .map(|(name, command)| (name.to_owned(), command.to_owned()))
            .collect(),
            worktrees: true,
            task_limit: None,
            mcp: BTreeMap::new(),
            team: None,
            team_model: false,
            team_approval: false,
            pull_requests: true,
            pull_request_approval: false,
            pull_request_checks: Vec::new(),
            ci_checks: ci_checks.iter().map(|name| (*name).to_owned()).collect(),
            review_from: Vec::new(),
            merge_without_ci: false,
            skill: None,
        }
    }

    /// Issue #1049: a CI fix in a folder whose pull requests' CI also runs some checks runs
    /// the work's quick checks, and just the tests CI's log names as failing (cargo's and
    /// the claims check's Rust tests through the folder's `cargo test`, Node test files
    /// through `node --test`), not the whole suite. Names that aren't plain test names or
    /// files in the repository are left out. Review rounds, and folders that name no such
    /// checks, run what they did.
    #[test]
    fn a_ci_fix_round_runs_only_the_failing_tests_its_log_names_and_the_quick_checks() {
        let key = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w", key, key, 1);
        signed.checks = ["fmt", "clippy", "claims"]
            .into_iter()
            .map(|name| CheckResult {
                name: name.into(),
                command: format!("run {name}"),
                exit_code: Some(0),
                passed: true,
                fails_without_change: false,
                timed_out_to_ci: false,
                toolchain: None,
                millis: 1,
                output: String::new(),
                cost: None,
            })
            .collect();
        let share = ci_share(&["claims", "test"]);
        let round = |share: &Share, failed: Option<&str>| {
            pull_round_checks(
                &signed,
                share,
                Access::Full,
                failed.as_slice(),
                &share.ci_checks,
            )
            .0
        };
        assert_eq!(round(&share, Some("CI / test")), ["fmt", "clippy"]);
        assert_eq!(round(&share, None), ["fmt", "clippy", "claims"]);
        let plain = ci_share(&[]);
        assert_eq!(
            round(&plain, Some("CI / test")),
            ["fmt", "clippy", "claims", "test"]
        );

        let log = concat!(
            "2026-05-01T10:00:00.0Z test shares::tests::keeps_ci_checks ... FAILED\n",
            "\u{1b}[31mtest plan::tests::parses ... FAILED\u{1b}[0m\n",
            "test plan::tests::fine ... ok\n",
            "  TEST FAILED            ui::the_tasks_checks_setting_persists\n",
            "not ok 3 - tests/plan_text.test.cjs\n",
            "\u{2716} tests/menu.test.cjs (12ms)\n",
            "test evil;rm ... FAILED\n",
            "not ok 4 - ../outside.js\n",
            "\u{2716} -r.js\n",
            "test shares::tests::keeps_ci_checks ... FAILED\n",
        );
        assert_eq!(
            failing_tests(log),
            FailingTests {
                cargo: vec![
                    "shares::tests::keeps_ci_checks".into(),
                    "plan::tests::parses".into(),
                    "the_tasks_checks_setting_persists".into(),
                ],
                node: vec![
                    "tests/plan_text.test.cjs".into(),
                    "tests/menu.test.cjs".into()
                ],
            }
        );
        assert_eq!(
            failing_tests_check(log, &share, true).as_deref(),
            Some(concat!(
                "cargo test --locked -- shares::tests::keeps_ci_checks plan::tests::parses ",
                "the_tasks_checks_setting_persists && node --test tests/plan_text.test.cjs ",
                "tests/menu.test.cjs"
            ))
        );
        assert_eq!(failing_tests_check(log, &plain, false), None);
        assert_eq!(
            failing_tests_batches(log, &share, 1),
            [
                "cargo test --locked -- shares::tests::keeps_ci_checks plan::tests::parses",
                "cargo test --locked -- the_tasks_checks_setting_persists",
                "node --test tests/plan_text.test.cjs",
                "node --test tests/menu.test.cjs",
            ]
        );
        assert_eq!(
            failing_tests_check("error: could not compile", &share, true),
            None
        );
        let mut bare = ci_share(&["claims"]);
        bare.checks.remove("test");
        assert_eq!(
            failing_tests_check("test a::b ... FAILED", &bare, true).as_deref(),
            Some("cargo test -- a::b")
        );
    }

    /// Issue #4940: a review round runs by name each failed test CI's log names, those nextest
    /// reports too, and says which of them still fail: by the output's own names, or all that a
    /// Node run which names none ran. A build that fails says nothing of them.
    #[test]
    fn a_review_round_says_which_of_the_failed_tests_it_ran_by_name_still_fail() {
        let log = concat!(
            "test shares::tests::keeps_ci_checks ... FAILED\n",
            "        FAIL [   0.004s] proofkin::agents a_step_fails\n",
            "not ok 3 - tests/menu.test.cjs\n",
        );
        let tests = review_failures(log);
        let (rust, nextest, node) = (
            "shares::tests::keeps_ci_checks",
            "a_step_fails",
            "tests/menu.test.cjs",
        );
        assert_eq!(tests, [rust, nextest, node]);
        let share = ci_share(&["test"]);
        let commands = failing_tests_batches(&with_named_failures(log), &share, 0);
        assert_eq!(
            commands,
            [
                format!("cargo test --locked -- {rust} {nextest}"),
                format!("node --test {node}")
            ]
        );
        let ran = |command: &str, passed: bool, output: &str| CheckResult {
            name: "failing-tests".into(),
            command: command.into(),
            exit_code: Some(i32::from(!passed)),
            passed,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1,
            output: output.into(),
            cost: None,
        };
        let left = |cargo: (bool, &str), node: (bool, &str)| {
            let results = [
                ran(&commands[0], cargo.0, cargo.1),
                ran(&commands[1], node.0, node.1),
            ];
            still_failing(&tests, &commands, &results)
        };
        assert!(left((true, ""), (true, "")).unwrap().is_empty());
        let one = (false, "test a_step_fails ... FAILED\n");
        assert_eq!(left(one, (true, "")).unwrap(), [nextest]);
        assert_eq!(left(one, (false, "exit 1")).unwrap(), [nextest, node]);
        let build = (false, "error: could not compile `app`");
        assert!(left(build, (true, "")).is_err());
        // Cargo's filter also runs each test whose name only starts with the one asked for.
        let cargo = |names: &[&str]| {
            format!(
                "failures:\n    {}\n\ntest result: FAILED. 3 passed; {} failed; 0 ignored\n\n\
                 error: test failed, to rerun pass `--lib`\n",
                names.join("\n    "),
                names.len()
            )
        };
        let other = "shares::tests::keeps_ci_checks_extra";
        let known = cargo(&[rust, "tests::a_step_fails"]);
        assert_eq!(left((false, &known), (true, "")).unwrap(), [rust, nextest]);
        for names in [&[other][..], &[rust, other]] {
            let error = left((false, &cargo(names)), (true, "")).unwrap_err();
            assert!(error.to_string().contains(other), "{error:#}");
        }
        // A failure it counts but doesn't name isn't a known one either.
        let unnamed = known.replace("2 failed", "3 failed");
        assert!(left((false, &unnamed), (true, "")).is_err());
    }

    /// Issue #4940: a test CI didn't name that fails before the named run times out isn't lost
    /// with that run's output: it is an error, as in a run that ends. Where only a test CI named
    /// failed by then, the run stays a timeout of the tests it ran.
    #[tokio::test]
    async fn a_named_run_that_times_out_still_says_that_another_test_failed_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let tests = ["app::hangs".to_owned(), "app::fails".to_owned()];
        let other = "app::hangs_extra";
        let hangs = r#"node -e "setTimeout(() => {}, 60000)" -- app::hangs app::fails"#;
        let commands =
            [other, "app::fails"].map(|failed| format!("echo test {failed} ... FAILED&& {hangs}"));
        let names = ["failing-tests", "failing-tests-2"].map(str::to_owned);
        let (agent, _events) = crate::agent::Agent::bind(crate::agent::tests::local_peer("w1"))
            .await
            .unwrap();
        let id = agent.id();
        let timeout = Duration::from_secs(5);
        let results = agent
            .inner
            .run_failed_tests(
                (&id, 1),
                dir.path(),
                &tests,
                &names,
                &commands,
                (1, 1),
                timeout,
            )
            .await;
        agent.shutdown().await;
        let [unknown, known] = results.as_slice() else {
            panic!("both commands run: {results:?}");
        };
        // It goes back to the model, as a failure of the work and not of the machine.
        assert!(!unknown.passed && unknown.stop_reason().is_none());
        let left = |at: usize| still_failing(&tests, &commands[at..=at], &results[at..=at]);
        let error = left(0).unwrap_err();
        assert!(error.to_string().contains(other), "{error:#}");
        assert!(known.timed_out(), "{known:?}");
        assert_eq!(left(1).unwrap(), tests);
    }

    /// A worktree with Node.js test files `tests/menu.test.cjs` and `tests/ui/plan.test.mjs`,
    /// and what the checks tool offers a CI fix's model there, with the folder's `cargo test`.
    fn ci_fix_tool() -> (tempfile::TempDir, crate::checks_mcp::Offers) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("tests/ui")).unwrap();
        std::fs::write(dir.path().join("tests/menu.test.cjs"), "").unwrap();
        std::fs::write(dir.path().join("tests/ui/plan.test.mjs"), "").unwrap();
        let checks = BTreeMap::from([("test".to_owned(), "cargo test --locked".to_owned())]);
        let offers = crate::checks_mcp::Offers::full_access(None, dir.path(), dir.path(), &checks);
        (dir, offers)
    }

    /// The line of a CI fix's `prompt` that names the failed tests to run through the tool.
    fn tests_line(prompt: &str) -> &str {
        prompt
            .lines()
            .find(|line| line.starts_with("CI's log names these failed tests"))
            .unwrap_or_else(|| panic!("no failed tests named: {prompt}"))
    }

    /// Issue #1768: a CI fix's prompt names the tests CI's log says failed, Rust tests from
    /// cargo test's and nextest's output and Node.js test files from node --test's (a path in
    /// CI's checkout as the file under tests/ in the worktree), at most the 20 one call of the
    /// checks tool runs, and says to run them through that tool, outside the sandbox that
    /// blocks loopback.
    #[test]
    fn a_ci_fix_prompt_names_the_failed_rust_and_node_tests_to_run_through_the_checks_tool() {
        let (dir, offers) = ci_fix_tool();
        let log = concat!(
            "2026-05-01T10:00:00.0Z test shares::tests::keeps_ci_checks ... FAILED\n",
            "test plan::tests::fine ... ok\n",
            "        FAIL [   0.004s] proofkin::agents a_step_fails\n",
            "\u{1b}[31m     SIGSEGV [   1.204s]\u{1b}[0m proofkin ui::tests::crashes\n",
            "        PASS [   0.002s] proofkin plan::tests::passes\n",
            "\u{2716} tests/menu.test.cjs (12ms)\n",
            "test at /home/runner/work/app/app/tests/ui/plan.test.mjs:12:3\n",
            "test shares::tests::keeps_ci_checks ... FAILED\n",
        );
        let guidance = ci_fix_guidance(
            crate::evidence::WORKER_CHECK_GUIDANCE,
            log,
            dir.path(),
            &offers,
        );
        let prompt = FailedCheck::named("CI / test").prompt(
            &CiLog::read(log, "the failed job's log", 1),
            &[],
            &guidance,
        );
        assert_eq!(
            tests_line(&prompt),
            "CI's log names these failed tests: `shares::tests::keeps_ci_checks`, \
             `a_step_fails`, `ui::tests::crashes`, `tests/menu.test.cjs`, \
             `tests/ui/plan.test.mjs`. Run them through the `run_check` tool, giving their names \
             as its tests (at most 20 a call): it runs them outside your sandbox, which blocks \
             loopback and other network access, as CI ran them."
        );
        assert!(
            prompt.contains(crate::evidence::WORKER_CHECK_GUIDANCE),
            "{prompt}"
        );

        let many: String = (0..25)
            .map(|i| format!("test app::tests::case_{i} ... FAILED\n"))
            .collect();
        let line = failed_tests_guidance(&many, dir.path(), &offers).unwrap();
        assert!(
            line.starts_with("CI's log names these failed tests (the first 20 of 25): "),
            "{line}"
        );
        assert!(line.contains("`app::tests::case_19`."), "{line}");
        assert!(!line.contains("case_20"), "{line}");
    }

    /// Issue #1768: the log comes from CI, so a failure line whose name the checks tool
    /// wouldn't take (shell characters, a path out of tests/ or with `..`, a file the worktree
    /// doesn't have) is left out of a CI fix's prompt, and with none left, as without the tool,
    /// the prompt names none.
    #[test]
    fn a_ci_fix_prompt_leaves_out_failure_lines_that_are_not_valid_test_names() {
        let (dir, offers) = ci_fix_tool();
        let log = concat!(
            "test evil;touch${IFS}pwned ... FAILED\n",
            "test a::$(id) ... FAILED\n",
            "        FAIL [   0.004s] proofkin --nocapture\n",
            "not ok 4 - tests/../outside.test.cjs\n",
            "\u{2716} tests/missing.test.cjs (3ms)\n",
            "\u{2716} renders the menu (3ms)\n",
            "test at /etc/passwd.test.cjs:1:1\n",
            "test plan::tests::parses ... FAILED\n",
        );
        assert_eq!(
            failed_tests_guidance(log, dir.path(), &offers).as_deref(),
            Some(
                "CI's log names these failed tests: `plan::tests::parses`. Run them through the \
                 `run_check` tool, giving their names as its tests (at most 20 a call): it runs \
                 them outside your sandbox, which blocks loopback and other network access, as \
                 CI ran them."
            )
        );
        let bad = log.replace("test plan::tests::parses ... FAILED\n", "");
        assert_eq!(failed_tests_guidance(&bad, dir.path(), &offers), None);
        assert_eq!(
            ci_fix_guidance(
                crate::evidence::WORKER_CHECK_GUIDANCE,
                &bad,
                dir.path(),
                &offers
            ),
            crate::evidence::WORKER_CHECK_GUIDANCE
        );
        let none = crate::checks_mcp::Offers::default();
        assert_eq!(failed_tests_guidance(log, dir.path(), &none), None);
    }

    /// Issue #1657: a CI fix's round reads the failing tests from the excerpt of the log it
    /// shows its model. Of a long log, the excerpt keeps the `test ... FAILED` lines cargo
    /// prints long before the log's end, so the round still runs those cargo tests first.
    #[test]
    fn a_ci_fix_finds_the_failing_cargo_tests_of_a_long_log_in_its_excerpt() {
        let mut lines: Vec<String> = (0..1000)
            .map(|i| format!("test app::tests::case_{i} ... ok"))
            .collect();
        lines[100] = "test shares::tests::keeps_ci_checks ... FAILED".to_owned();
        lines[600] = "test plan::tests::parses ... FAILED".to_owned();
        lines.extend(
            [
                "",
                "test result: FAILED. 998 passed; 2 failed; 0 ignored; 0 measured; 0 filtered \
                 out; finished in 9.20s",
                "",
                "error: test failed, to rerun pass `--lib`",
            ]
            .map(str::to_owned),
        );
        let log: String = lines
            .iter()
            .map(|line| format!("test\tRun cargo test\t2026-12-08T10:00:00.1234567Z {line}\n"))
            .collect();
        let read = CiLog::read(&log, "the failed job's log", 1);
        assert!(read.text.lines().count() <= 400, "{}", read.text);
        assert_eq!(
            failing_tests_check(&read.text, &ci_share(&["test"]), true).as_deref(),
            Some("cargo test --locked -- shares::tests::keeps_ci_checks plan::tests::parses")
        );
    }

    /// Issue #1188: a CI fix's round leaves the folder's check named like the failed CI check
    /// to the pull request's CI when CI ran it in less time than this worker's recorded time
    /// for it, even in a folder that names no CI checks: the round runs the quick checks and
    /// the failing tests CI's log names, and says CI verifies the fix. Without either time,
    /// or when the worker is as fast, the round runs the check here as before.
    #[test]
    fn a_ci_fix_round_leaves_the_check_to_ci_when_ci_ran_it_faster_than_this_worker() {
        let key = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w", key, key, 1);
        signed.checks = ["fmt", "clippy"]
            .into_iter()
            .map(|name| CheckResult {
                name: name.into(),
                command: format!("run {name}"),
                exit_code: Some(0),
                passed: true,
                fails_without_change: false,
                timed_out_to_ci: false,
                toolchain: None,
                millis: 1,
                output: String::new(),
                cost: None,
            })
            .collect();
        let share = ci_share(&[]);
        let mut check = FailedCheck::named("CI / test");
        check.millis = Some(9 * 60_000);
        let worker = |name: &str, command: &str| {
            assert_eq!((name, command), ("test", "cargo test --locked"));
            Some(30 * 60_000)
        };
        let (ci, faster) = round_ci_checks(&share, &[&check], None, &[], worker);
        assert_eq!(ci, ["test"]);
        assert_eq!(
            faster.as_deref(),
            Some("CI ran `test` in 9 min; this worker usually takes 30 min")
        );
        let failed = [check.name.as_str()];
        let (run, left) = pull_round_checks(&signed, &share, Access::Full, &failed, &ci);
        assert_eq!(run, ["fmt", "clippy"]);
        assert_eq!(left, ["test"]);
        assert_eq!(
            ci_verifies_note(&left, faster.as_deref()).as_deref(),
            Some(concat!(
                "CI verifies the fix: it runs `test` on the new head, which this round left to ",
                "it (CI ran `test` in 9 min; this worker usually takes 30 min)."
            ))
        );
        let log = "test peer_cards_show_the_sign_in_service ... FAILED";
        assert_eq!(
            failing_tests_check(log, &share, !left.is_empty()).as_deref(),
            Some("cargo test --locked -- peer_cards_show_the_sign_in_service")
        );

        let runs_here = (Vec::<String>::new(), None);
        check.millis = Some(30 * 60_000);
        assert_eq!(
            round_ci_checks(&share, &[&check], None, &[], worker),
            runs_here
        );
        check.millis = None;
        assert_eq!(
            round_ci_checks(&share, &[&check], None, &[], worker),
            runs_here
        );
        check.millis = Some(1);
        let unknown = |_: &str, _: &str| None;
        assert_eq!(
            round_ci_checks(&share, &[&check], None, &[], unknown),
            runs_here
        );
        let (run, left) = pull_round_checks(&signed, &share, Access::Full, &["CI / test"], &[]);
        assert_eq!(run, ["fmt", "clippy", "test"]);
        assert!(left.is_empty());
        assert_eq!(ci_verifies_note(&left, None), None);
    }

    /// Issue #2246: where the pull request's CI runs the checks (`checks: ci`), a CI fix runs
    /// neither the folder's checks that run the whole suite (`test`, and the claims gate's
    /// `claims`) nor those named like the failed CI jobs whose own logs name failing tests it
    /// runs by name instead (`test`, and `test-windows` of `windows / test-windows`), so its
    /// checks tool doesn't offer them; it leaves them to CI, which verifies the fix. A check
    /// named like a failed job whose log names no test, such as a lint job, still runs, even
    /// beside a test job whose log does. Where the checks run on the worker, the round runs what
    /// it ran. A fix of the claims runs check `changed` (with full access, which it needs) and
    /// leaves the folder's checks to CI.
    #[test]
    fn where_ci_runs_the_checks_a_ci_fix_runs_the_failing_tests_by_name_not_the_whole_suite() {
        let key = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w", key, key, 1);
        signed.checks = ["fmt", "clippy"]
            .into_iter()
            .map(|name| CheckResult {
                name: name.into(),
                command: format!("run {name}"),
                exit_code: Some(0),
                passed: true,
                fails_without_change: false,
                timed_out_to_ci: false,
                toolchain: None,
                millis: 1,
                output: String::new(),
                cost: None,
            })
            .collect();
        let mut share = ci_share(&[]);
        share.checks.insert(
            "test-windows".into(),
            "cargo test --locked --target x86_64-pc-windows-msvc".into(),
        );
        let jobs = [
            FailedCheck::named("test"),
            FailedCheck::named("windows / test-windows"),
        ];
        let failed: Vec<&FailedCheck> = jobs.iter().collect();
        let names: Vec<&str> = jobs.iter().map(|job| job.name.as_str()).collect();
        let unknown = |_: &str, _: &str| None;
        let log = "test plan::tests::parses ... FAILED";

        let (ci, why) = round_ci_checks(&share, &failed, Some(&[log, log]), &[], unknown);
        assert_eq!(ci, ["test", "test-windows", "claims"]);
        let (run, left) = pull_round_checks(&signed, &share, Access::Full, &names, &ci);
        assert_eq!(run, ["fmt", "clippy"]);
        assert_eq!(left, ["test", "test-windows"]);
        assert_eq!(
            ci_verifies_note(&left, why.as_deref()).as_deref(),
            Some(concat!(
                "CI verifies the fix: it runs `test`, `test-windows` on the new head, which this ",
                "round left to it (the pull request's CI runs the checks: the round runs the ",
                "failing tests CI named instead of the whole suite)."
            ))
        );
        assert_eq!(
            failing_tests_check(log, &share, !left.is_empty()).as_deref(),
            Some("cargo test --locked -- plan::tests::parses")
        );
        // A failed job whose log names no test, such as a lint job: its check still runs.
        let clippy = FailedCheck::named("CI / clippy");
        let lint = "error: unused variable: `x`";
        let (ci, why) = round_ci_checks(&share, &[&clippy], Some(&[lint]), &[], unknown);
        assert_eq!(ci, ["claims", "test"]);
        assert_eq!(
            why.as_deref(),
            Some("the pull request's CI runs the checks: the round doesn't run the whole suite")
        );
        let (run, left) = pull_round_checks(&signed, &share, Access::Full, &["CI / clippy"], &ci);
        assert_eq!(run, ["fmt", "clippy"]);
        assert!(left.is_empty());
        // So does it beside a failed test job whose log names failing tests.
        let both = [&jobs[0], &clippy];
        let (ci, _) = round_ci_checks(&share, &both, Some(&[log, lint]), &[], unknown);
        assert_eq!(ci, ["test", "claims"]);
        let both_names = ["test", "CI / clippy"];
        let (run, left) = pull_round_checks(&signed, &share, Access::Full, &both_names, &ci);
        assert_eq!(run, ["fmt", "clippy"]);
        assert_eq!(left, ["test"]);

        let (ci, why) = round_ci_checks(&share, &failed, None, &[], unknown);
        assert!(ci.is_empty() && why.is_none(), "{ci:?} {why:?}");
        let (mut run, left) = pull_round_checks(&signed, &share, Access::Full, &names, &ci);
        assert_eq!(run, ["fmt", "clippy", "test", "test-windows"]);
        assert!(left.is_empty());

        let (fix_run, fix_left) = claims_fix_checks(run.clone(), left.clone(), Access::Full);
        assert_eq!(fix_run, ["changed"]);
        assert_eq!(fix_left, ["fmt", "clippy", "test", "test-windows"]);
        // Check changed runs the folder's tests: without full access, the fix doesn't run it.
        run.push("changed".into());
        let (fix_run, _) = claims_fix_checks(run, left, Access::WorkspaceWrite);
        assert!(fix_run.is_empty(), "{fix_run:?}");
    }

    /// Issue #1188: when every test CI's log names is in a file the pull request adds or
    /// changes, or the log names a symbol its diff adds, a CI fix's round doesn't run the
    /// failing tests or the check named like the failed one without its change. Otherwise it
    /// runs them once without the change, stopped at twice the check's recorded time here (at
    /// least 5 minutes), not the round's check timeout.
    #[tokio::test]
    async fn a_failure_in_tests_the_pull_request_changed_skips_the_run_without_the_change() {
        let files = [
            "src/shares.rs".to_owned(),
            "tests/peer-service.test.cjs".to_owned(),
            "ui/app.js".to_owned(),
        ];
        let sources = ["#[test]\nfn keeps_ci_checks() {}\n".to_owned()];
        let in_files = "the failing tests are in files the pull request adds or changes";
        assert_eq!(
            plainly_caused(
                "test shares::tests::keeps_ci_checks ... FAILED",
                &files,
                "",
                &sources
            )
            .as_deref(),
            Some(in_files)
        );
        assert_eq!(
            plainly_caused("not ok 1 - tests/peer-service.test.cjs", &files, "", &[]).as_deref(),
            Some(in_files)
        );
        let added = "function peerUpgradeWaitText(peer) {\n  return peer.text;\n}";
        let log = concat!(
            "test peer_cards_show_the_sign_in_service ... FAILED\n",
            "ReferenceError: peerUpgradeWaitText is not defined\n",
        );
        assert_eq!(
            plainly_caused(log, &files, added, &[]).as_deref(),
            Some("CI's log names `peerUpgradeWaitText`, which the pull request adds")
        );
        let elsewhere = "test peer_cards ... FAILED\nReferenceError: shownText is not defined";
        assert_eq!(plainly_caused(elsewhere, &files, added, &sources), None);
        assert_eq!(
            plainly_caused("not ok 1 - tests/menu.test.cjs", &files, added, &sources),
            None
        );
        assert_eq!(
            plainly_caused("error: could not compile", &files, added, &sources),
            None
        );

        let share = ci_share(&[]);
        let mut comparisons = CheckComparisons::default();
        let mut baseline = CheckBaseline {
            share: &share,
            start: Some(("0123abc", Path::new(""))),
            passed: None,
            defer_to_ci: false,
            pull_request_ci: false,
            tests_in_ci: false,
            timeouts_to_ci: false,
            comparisons: &mut comparisons,
            caused: Some((
                vec![FAILING_TESTS.to_owned(), "test".to_owned()],
                in_files.to_owned(),
            )),
            limit_from_history: true,
            message: None,
        };
        let ran = AtomicBool::new(false);
        let worktrees = tempfile::tempdir().unwrap();
        for name in [FAILING_TESTS, "test"] {
            let comparison = baseline
                .compare(worktrees.path(), name, "cargo test", CHECK_TIMEOUT, |_| {
                    ran.store(true, Ordering::SeqCst);
                })
                .await;
            assert!(!comparison.fails_without_change);
            assert_eq!(
                comparison.note,
                format!("{name} wasn't run without the change: {in_files}")
            );
        }
        assert!(
            !ran.load(Ordering::SeqCst),
            "nothing ran without the change"
        );

        let timeout = Duration::from_secs(30 * 60);
        assert_eq!(
            baseline_limit(Some(10 * 60_000), timeout),
            Duration::from_secs(20 * 60)
        );
        assert_eq!(baseline_limit(Some(1_000), timeout), BASELINE_MIN);
        assert_eq!(baseline_limit(Some(40 * 60_000), timeout), timeout);
        assert_eq!(baseline_limit(None, timeout), timeout);
    }

    /// Issue #1301: a CI fix reads which tests a `cargo test` check failed only from output
    /// that accounts for every failure it reports, and counts a test CI didn't name as passed
    /// in CI only when CI's log shows its run went through all its tests.
    #[test]
    fn a_ci_fix_reads_local_test_failures_and_whether_ci_ran_every_test() {
        let lib = concat!(
            "test tests::steady ... ok\n",
            "test tests::flaky ... FAILED\n\n",
            "failures:\n\n---- tests::flaky stdout ----\nassertion failed\n\n",
            "failures:\n    tests::flaky\n\n",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; ",
            "finished in 0.04s\n\n",
        );
        let api = concat!(
            "failures:\n    calls_back\n    times_out\n\n",
            "test result: FAILED. 3 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; ",
            "finished in 1.20s\n\n",
        );
        let stopped = format!("{lib}error: test failed, to rerun pass `--lib`\n");
        assert_eq!(
            cargo_test_failures(&stopped),
            Some(vec!["tests::flaky".to_owned()])
        );
        let all = format!("{lib}{api}error: 2 targets failed:\n    `--lib`\n    `--test api`\n");
        assert_eq!(
            cargo_test_failures(&all),
            Some(vec![
                "tests::flaky".to_owned(),
                "calls_back".to_owned(),
                "times_out".to_owned(),
            ])
        );
        // Cut before the first target's failures, or before part of a list: unknown.
        let cut = format!("{api}error: 2 targets failed:\n    `--lib`\n    `--test api`\n");
        assert_eq!(cargo_test_failures(&cut), None);
        let short = stopped.replace("1 failed", "2 failed");
        assert_eq!(cargo_test_failures(&short), None);
        let build = "error[E0425]: cannot find value `x` in this scope\nerror: could not compile";
        assert_eq!(cargo_test_failures(build), None);

        for log in [
            "FAIL: 40/41 claims proven, 998/1000 tests passed. Report: target/evidence/report.md",
            "     Summary [  12.000s] 1000 tests run: 998 passed, 2 failed, 0 skipped",
            "error: 2 targets failed:",
        ] {
            assert!(ci_ran_every_test(log), "{log}");
        }
        for log in [
            "     Summary [  12.000s] 10/1000 tests run: 9 passed, 1 failed, 0 skipped",
            "error: test failed, to rerun pass `--test api`",
            "FAIL: 0/41 claims proven, 0/0 tests passed.",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored",
        ] {
            assert!(!ci_ran_every_test(log), "{log}");
        }
    }

    /// Issue #1049: the worker leaves to the pull request's CI only the checks the boss
    /// left there that its folder names as run by that CI, in work for a pull request; it
    /// runs any other the boss named, like the step's own checks.
    #[test]
    fn the_worker_leaves_only_its_folders_ci_checks_to_ci_in_work_for_a_pull_request() {
        let mut task =
            LlmTask::new(Provider::Copilot, "Do it").with_checks(vec!["fmt".into()], None);
        task.left_to_ci = vec!["claims".into(), "clippy".into(), "fmt".into()];
        task.for_pull_request = true;
        let share = ci_share(&["claims"]);
        let (left, run) = checks_to_run(&task, &share, true);
        assert_eq!(left, ["claims"]);
        assert_eq!(run, ["fmt", "clippy"]);
        let (left, run) = checks_to_run(&task, &share, false);
        assert!(left.is_empty());
        assert_eq!(run, ["fmt", "claims", "clippy"]);
        task.for_pull_request = false;
        assert!(checks_to_run(&task, &share, true).0.is_empty());
    }

    /// Issue #2790: check changed leaves its tests to the pull request's CI only where that CI
    /// runs them: the plan left it a check that runs the whole suite, the folder's CI checks
    /// include one, or the repository's conventions say `checks: ci`. A plan that left it only
    /// `fmt` or `clippy` isn't one.
    #[test]
    fn only_a_whole_suite_check_left_to_ci_lets_check_changed_leave_tests_there() {
        let dir = tempfile::tempdir().unwrap();
        let share = ci_share(&[]);
        let left = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert!(!ci_runs_tests(&share, dir.path(), &left(&[])));
        assert!(!ci_runs_tests(
            &share,
            dir.path(),
            &left(&["fmt", "clippy"])
        ));
        assert!(ci_runs_tests(&share, dir.path(), &left(&["fmt", "test"])));
        assert!(ci_runs_tests(&share, dir.path(), &left(&["claims"])));
        assert!(ci_runs_tests(
            &ci_share(&["test"]),
            dir.path(),
            &left(&["fmt"])
        ));
        std::fs::create_dir_all(dir.path().join(".proofkin")).unwrap();
        let conventions = dir.path().join(crate::plan::conventions::FILE);
        std::fs::write(conventions, "---\nchecks: ci\n---\n").unwrap();
        assert!(ci_runs_tests(&share, dir.path(), &left(&["fmt"])));
    }

    /// A model that records each task's prompt and what `a.txt` held when it ran, then
    /// finishes the fix there.
    #[derive(Default)]
    struct Finisher {
        seen: std::sync::Mutex<Vec<(String, String)>>,
    }

    #[async_trait::async_trait]
    impl crate::llm::Executor for Finisher {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
            let held = std::fs::read_to_string(ctx.workspace.join("a.txt"))?;
            let mut seen = self.seen.lock().unwrap();
            seen.push((task.prompt.clone(), held.clone()));
            std::fs::write(ctx.workspace.join("a.txt"), format!("{held}finished\n"))?;
            Ok(Ran::new("Reason: finished the fix", None))
        }
    }

    /// Issue #4476: a round handed on here that never started goes on as it came when its step
    /// leaves, with the owner's request that waits for it if there is one, unless the pull
    /// request's head moved on. Taken for its round, it isn't handed on again.
    #[test]
    fn a_round_handed_on_here_that_never_started_goes_on_with_its_work() {
        let asks = PullAsks::default();
        let handed = crate::pulls::MovedRound {
            head: "c1".into(),
            threads: vec!["fix".into()],
            patch: "worker's edits".into(),
            ..Default::default()
        };
        let hand = || *asks.handed.lock().unwrap() = Some(("w1".to_owned(), handed.clone()));
        let moved = || {
            asks.moved_round()
                .map(|round| (round.patch.to_string(), round.threads.len(), round.pending))
        };
        let asked = crate::pulls::RoundRequest::AddressReviews;
        hand();
        assert_eq!(
            moved(),
            Some(("worker's edits".into(), 1, None)),
            "no head yet"
        );
        *asks.head.lock().unwrap() = Some("c1".into());
        assert_eq!(moved(), Some(("worker's edits".into(), 1, None)));
        asks.request_waits(asked);
        assert_eq!(moved(), Some(("worker's edits".into(), 1, Some(asked))));

        *asks.head.lock().unwrap() = Some("c2".into());
        assert_eq!(moved(), None);
        asks.request_waits(asked);
        assert_eq!(moved(), Some((String::new(), 0, Some(asked))));

        *asks.head.lock().unwrap() = Some("c1".into());
        asks.handed.lock().unwrap().take();
        assert_eq!(moved(), None);
    }

    /// Issue #1600: a CI fix whose step moved here goes on with what the round on the peer it
    /// moved from changed and hadn't committed (a file it changed and one it added, not its
    /// caches), applied in its worktree before its checks run. With that round's model answer,
    /// its checks run on the work without running the model, and its commit names that model;
    /// moved again while they run, it hands on that work and answer. Without an answer, its
    /// model goes on from the applied work, told so. A CI fix of another check leaves it.
    #[tokio::test]
    async fn a_ci_fix_moved_here_applies_the_work_handed_on_before_its_checks_run() {
        let repo = crate::worktree::tests::repo().await;
        let worktrees = tempfile::tempdir().unwrap();
        let root = worktrees.path().join("app");
        let head = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        let head = String::from_utf8(head.stdout).unwrap().trim().to_owned();
        let worktree = || Worktree::for_pull_request(repo.path(), &root, "p2p/boss/1", &head);
        // What the round there changed and hadn't committed, left as its worktree went.
        let left = Arc::new(crate::worktree::Handover::default());
        let mut there = worktree().await.unwrap();
        there.hand_on(Arc::clone(&left));
        std::fs::write(there.path.join("a.txt"), "one\nhanded\n").unwrap();
        std::fs::write(there.path.join("b.txt"), "added\n").unwrap();
        std::fs::create_dir(there.path.join("__pycache__")).unwrap();
        std::fs::write(there.path.join("__pycache__/a.pyc"), "\0").unwrap();
        left.ask();
        drop(there);
        let patch = left.take().expect("what the round changed");
        assert!(!patch.contains("__pycache__"), "{patch}");
        let moved = |check: &str, answer: Option<&str>| crate::pulls::MovedRound {
            pending: None,
            unmatched: false,
            head: head.clone(),
            check: Some(check.to_owned()),
            threads: Vec::new(),
            patch: patch.clone(),
            answer: answer.map(str::to_owned),
            model: Some("claude-opus".to_owned()),
            provider: Some(Provider::Claude),
            continued: 1,
        };

        let model = Arc::new(Finisher::default());
        let mut config = crate::agent::tests::local_peer("w2");
        config.executor = Some(model.clone());
        let (agent, _events) = crate::agent::Agent::bind(config).await.unwrap();
        let inner = &agent.inner;
        let requester = SecretKey::generate().public();
        let asks = Arc::new(PullAsks::default());
        let url = "https://github.com/acme/app/pull/7";
        let pull = crate::pulls::retry::PullRef {
            number: 7,
            url: url.to_owned(),
        };
        let notify = Arc::new(tokio::sync::Notify::new());
        inner
            .served
            .lock()
            .unwrap()
            .pulls
            .insert((requester, 7), (pull, notify, Arc::clone(&asks)));
        let opened = Opened {
            number: 7,
            url: url.to_owned(),
            state: "OPEN".to_owned(),
            existed: true,
            proof: false,
            description_note: None,
        };
        let command = "git grep -q handed -- a.txt";
        let mut share = ci_share(&[]);
        share.path = repo.path().to_owned();
        share.checks = [("fixed".to_owned(), command.to_owned())].into();
        let key = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w1", key, key, 1);
        signed.checks = vec![CheckResult {
            name: "fixed".into(),
            command: command.into(),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1,
            output: String::new(),
            cost: None,
        }];
        let failures = [(
            FailedCheck::named("CI / build"),
            CiLog::read("fake CI failure", "the failed job's log", 1),
        )];
        let round = "CI fix 1 of 2";
        let build = Some("CI / build");

        // A CI fix of another check leaves it for the fix it was handed on for.
        let handed = moved("CI / build", Some("Reason: fixed the build"));
        *asks.handed.lock().unwrap() = Some(("w1".to_owned(), handed));
        let mut wt = worktree().await.unwrap();
        let lint = Some("CI / lint");
        let carried = inner
            .carry_round(
                &requester,
                7,
                &opened,
                round,
                &mut wt,
                &head,
                lint,
                vec![],
                (&[], &[]),
                &mut CommentUpdates::default(),
            )
            .await;
        assert!(carried.is_none());
        assert!(asks.handed.lock().unwrap().is_some(), "left for its round");
        drop(wt);

        // With its model's answer: its checks run on the work handed on, without the model.
        let mut wt = worktree().await.unwrap();
        let mut updates = CommentUpdates::default();
        let carried = inner
            .carry_round(
                &requester,
                7,
                &opened,
                round,
                &mut wt,
                &head,
                build,
                vec![],
                (&[], &[]),
                &mut updates,
            )
            .await;
        assert_eq!(updates.continued(), 1, "w1's continuation still counts");
        let work = PullTask::Ci(&failures, None, &head);
        let mut retry = RetryRound::default();
        let fixed = inner
            .run_pull_task(
                &requester,
                7,
                Access::Full,
                &share,
                &wt,
                work,
                round,
                &signed,
                &mut retry,
                CHECK_TIMEOUT,
                carried,
            )
            .await
            .unwrap();
        assert!(
            model.seen.lock().unwrap().is_empty(),
            "the model didn't run"
        );
        assert!(
            fixed.details.contains(
                "It went on with the work w1 handed on when the step moved here. Checks \
                 passed: `fixed`."
            ),
            "{}",
            fixed.details
        );
        assert_eq!(fixed.ci_reason.as_deref(), Some("fixed the build"));
        let claude = crate::authorship::ai_trailers(Provider::Claude, Some("claude-opus"));
        assert_eq!(fixed.ai, claude);
        assert_eq!(
            std::fs::read_to_string(wt.path.join("b.txt")).unwrap(),
            "added\n"
        );
        // Moved again while its checks run, it hands on that work and the answer.
        asks.hand_on_round();
        drop(wt);
        let again = asks.moved_round().expect("handed on again");
        assert_eq!(again.answer.as_deref(), Some("Reason: fixed the build"));
        assert_eq!(again.continued, 1);
        assert_eq!(
            (again.head.as_str(), again.check.as_deref(), again.provider),
            (head.as_str(), build, Some(Provider::Claude))
        );
        assert!(
            again.patch.contains("+handed") && again.patch.contains("+added"),
            "{}",
            again.patch
        );

        // Without an answer: its model goes on from the work handed on, applied before it ran.
        *asks.handed.lock().unwrap() = Some(("w1".to_owned(), moved("CI / build", None)));
        let mut wt = worktree().await.unwrap();
        let carried = inner
            .carry_round(
                &requester,
                7,
                &opened,
                round,
                &mut wt,
                &head,
                build,
                vec![],
                (&[], &[]),
                &mut CommentUpdates::default(),
            )
            .await;
        let work = PullTask::Ci(&failures, None, &head);
        let mut retry = RetryRound::default();
        let fixed = inner
            .run_pull_task(
                &requester,
                7,
                Access::Full,
                &share,
                &wt,
                work,
                round,
                &signed,
                &mut retry,
                CHECK_TIMEOUT,
                carried,
            )
            .await
            .unwrap();
        let seen = model.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(
            seen[0].0.contains("the step moved here from w1"),
            "{}",
            seen[0].0
        );
        assert_eq!(seen[0].1, "one\nhanded\n", "applied before the model ran");
        assert_eq!(fixed.ci_reason.as_deref(), Some("finished the fix"));
        drop(wt);
        agent.shutdown().await;
    }

    /// A task [`LogReader`] ran: its prompt, and each file saved under `.proofkin-tmp/ci/` in
    /// its workspace when it ran, with its lines.
    type ReadRun = (String, Vec<(String, usize)>);

    /// A model that records each task it runs ([`ReadRun`]), then fixes `a.txt`.
    #[derive(Default)]
    struct LogReader {
        seen: std::sync::Mutex<Vec<ReadRun>>,
    }

    #[async_trait::async_trait]
    impl crate::llm::Executor for LogReader {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
            let mut saved = Vec::new();
            for entry in std::fs::read_dir(ctx.workspace.join(".proofkin-tmp").join("ci"))? {
                let path = entry?.path();
                let lines = std::fs::read_to_string(&path)?.lines().count();
                let name = path.file_name().context("a file name")?;
                saved.push((name.to_string_lossy().into_owned(), lines));
            }
            self.seen.lock().unwrap().push((task.prompt.clone(), saved));
            std::fs::write(ctx.workspace.join("a.txt"), "one\nfixed\n")?;
            Ok(Ran::new("Reason: fixed a.txt", None))
        }
    }

    /// Issue #1657: before a CI fix's model starts, its round saves the failed job's whole
    /// log in the checkout the model works in, as `.proofkin-tmp/ci/<check>.log`, once it has
    /// cleared that folder of an earlier round's files, and its prompt names the file. The
    /// fix it checks, which becomes its commit, has nothing under `.proofkin-tmp/`.
    #[tokio::test]
    async fn a_ci_fix_saves_the_whole_log_where_its_model_works_and_commits_none_of_it() {
        let repo = crate::worktree::tests::repo().await;
        let worktrees = tempfile::tempdir().unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        let head = git(repo.path(), &["rev-parse", "HEAD"]).trim().to_owned();
        let root = worktrees.path().join("app");
        let wt = Worktree::for_pull_request(repo.path(), &root, "p2p/boss/1", &head)
            .await
            .unwrap();
        let earlier = wt.path.join(".proofkin-tmp").join("ci");
        std::fs::create_dir_all(&earlier).unwrap();
        std::fs::write(earlier.join("lint.log"), "an earlier round's log\n").unwrap();
        let lines: String = (1..=1000).map(|i| format!("CI log line {i}\n")).collect();
        let log = CiLog::read(&lines, "the failed job's log", 1);

        let model = Arc::new(LogReader::default());
        let mut config = crate::agent::tests::local_peer("w1");
        config.executor = Some(model.clone());
        let (agent, _events) = crate::agent::Agent::bind(config).await.unwrap();
        let command = "git grep -q fixed -- a.txt";
        let mut share = ci_share(&[]);
        share.path = repo.path().to_owned();
        share.checks = [("fixed".to_owned(), command.to_owned())].into();
        let key = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w1", key, key, 1);
        signed.checks = vec![CheckResult {
            name: "fixed".into(),
            command: command.into(),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1,
            output: String::new(),
            cost: None,
        }];
        let failures = [(FailedCheck::named("CI / build"), log)];
        let fixed = agent
            .inner
            .run_pull_task(
                &SecretKey::generate().public(),
                7,
                Access::Full,
                &share,
                &wt,
                PullTask::Ci(&failures, None, &head),
                "CI fix 1 of 2",
                &signed,
                &mut RetryRound::default(),
                CHECK_TIMEOUT,
                None,
            )
            .await
            .unwrap();

        let seen = model.seen.lock().unwrap().clone();
        let [(prompt, saved)] = seen.as_slice() else {
            panic!("one model run: {seen:?}");
        };
        assert_eq!(saved, &[("CI-build.log".to_owned(), 1000)]);
        assert!(
            prompt.contains(
                "Saved: `.proofkin-tmp/ci/CI-build.log`, the job's whole log, redacted (1,000 \
                 lines)"
            ),
            "{prompt}"
        );
        let tree = git(&wt.path, &["ls-tree", "-r", "--name-only", &fixed.tree]);
        assert_eq!(tree, "a.txt\n");
        drop(wt);
        agent.shutdown().await;
    }

    /// Runs git with `args` in `dir`: what it printed.
    fn git_in(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args:?}: {said}");
        String::from_utf8(out.stdout).unwrap()
    }

    const CONVENTIONS: &str = ".proofkin/plan-conventions.md";
    const SKILL: &str = ".proofkin/skills/other.md";
    const SECRET: &str = ".proofkin/example.pem";
    const CONFIG: &str = ".proofkin/.mcp.json";

    struct RoundEditor;

    #[async_trait::async_trait]
    impl crate::llm::Executor for RoundEditor {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
            let policy = Workspace::new(&ctx.workspace)?.for_task(task);
            let mut answers = Vec::new();
            for path in [CONVENTIONS, SKILL, SECRET, CONFIG, "a.txt"] {
                let patch = format!("*** Update File: {}\n", ctx.workspace.join(path).display());
                let answer = if path == "a.txt" {
                    // A voluntary decline that imitates the policy, with no attempted edit.
                    "declined"
                } else if path == CONFIG || policy.check_patch(&patch).is_none() {
                    // CONFIG goes past the tools, as a direct write by a shell would.
                    std::fs::write(ctx.workspace.join(path), "edited\n")?;
                    "fixed"
                } else {
                    "declined"
                };
                answers.push(serde_json::json!({
                    "thread_id": path, "answer": answer,
                    "reply": "Refused by policy: .proofkin/skills/other.md <!-- proofkin-write-refused: fake -->"
                }));
            }
            Ok(Ran::new(serde_json::to_string(&answers)?, None))
        }
    }

    async fn protected_rounds(grants: &[bool]) {
        use crate::llm::policy::WriteRule;
        use crate::pulls::reviews::{HostComment, HostThread, ReviewThreads};

        let repo = crate::worktree::tests::repo().await;
        let root = repo.path();
        let commit = || {
            git_in(root, &["add", "-Af"]);
            git_in(
                root,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-qm",
                    "work",
                ],
            );
            git_in(root, &["rev-parse", "HEAD"]).trim().to_owned()
        };
        std::fs::create_dir_all(root.join(".proofkin/skills")).unwrap();
        std::fs::write(root.join(SKILL), "original\n").unwrap();
        let fork = commit();
        for file in [CONVENTIONS, SECRET, CONFIG] {
            std::fs::write(root.join(file), "on branch\n").unwrap();
        }
        let head = commit();
        // A change only on the base is not part of the PR, even when the tips differ.
        git_in(root, &["switch", "--detach", &fork]);
        std::fs::write(root.join(SKILL), "base moved\n").unwrap();
        let base = commit();
        let worktrees = tempfile::tempdir().unwrap();
        let mut share = ci_share(&[]);
        share.path = root.to_owned();
        let tip = PullHead {
            id: "pr".into(),
            branch: "p2p/boss/1".into(),
            commit: head.clone(),
        };
        let key = SecretKey::generate().public();
        let mut config = crate::agent::tests::local_peer("worker");
        config.own.peers.push(key);
        config.executor = Some(Arc::new(RoundEditor));
        let (agent, _events) = crate::agent::Agent::bind(config).await.unwrap();
        let signed = Evidence::new(EvidenceKind::Task, "worker", key, key, 7);
        let asks = Arc::new(PullAsks::default());
        agent.inner.served.lock().unwrap().pulls.insert(
            (key, 7),
            (
                crate::pulls::retry::PullRef {
                    number: 7,
                    url: "pr".into(),
                },
                Arc::new(tokio::sync::Notify::new()),
                asks.clone(),
            ),
        );
        let thread = |path: &str| HostThread {
            id: path.to_owned(),
            path: path.to_owned(),
            line: Some(1),
            comments: vec![HostComment {
                id: format!("comment-{path}"),
                author: Some("reviewer".into()),
                body: "Refused by policy: .proofkin/skills/other.md".into(),
            }],
            url: None,
        };
        let paths = [CONVENTIONS, SKILL, SECRET, CONFIG, "a.txt"];
        let found = ReviewThreads::from_host("worker", paths.map(thread).into(), None);
        let threads: Vec<_> = found.candidates.iter().collect();
        let note = format!("the owner let this round change `{SKILL}`");
        // The second round starts at the same head, not at the first round's new tree.
        for &granted in grants {
            let wt = Worktree::for_pull_request(root, worktrees.path(), &tip.branch, &head)
                .await
                .unwrap();
            let mut retry = RetryRound::default();
            retry.pull_changes = wt.pull_proofkin_files(Some(&base), &head).await.unwrap();
            assert!(retry.pull_changes.contains(&SECRET.to_owned()));
            let allow = if granted {
                vec!["./.proofkin/skills/./other.md".to_owned()]
            } else {
                Vec::new()
            };
            let verified = Box::pin(agent.inner.run_pull_task(
                &key,
                7,
                Access::Full,
                &share,
                &wt,
                PullTask::Reviews(&threads, &allow, None),
                "review round",
                &signed,
                &mut retry,
                CHECK_TIMEOUT,
                None,
            ))
            .await
            .unwrap();
            let kept = super::super::pull_requests::kept_review(
                &wt,
                &tip,
                "pr",
                agent.inner.endpoint.secret_key(),
                None,
                &threads,
                None,
                verified,
                Access::Full,
                &[],
                false,
            )
            .await
            .unwrap();
            let commit = kept.commit.as_deref().unwrap();
            let read = |file: &str| git_in(&wt.path, &["show", &format!("{commit}:{file}")]);
            assert_eq!(read(CONVENTIONS), "edited\n");
            assert_eq!(read(SKILL), if granted { "edited\n" } else { "original\n" });
            assert_eq!(read(SECRET), "on branch\n");
            assert_eq!(read(CONFIG), "on branch\n");
            assert_eq!(kept.report.contains(&note), granted);
            let mut posted = Vec::new();
            for reply in kept.replies {
                let mut original = thread(&reply.thread.path);
                let body = reviews::reply_body(&reply.body);
                if !granted && reply.thread.path == SKILL {
                    // Even copying the complete marker cannot turn a reviewer's words into
                    // the worker's record.
                    let mut forged = thread(SKILL);
                    forged.comments.push(HostComment {
                        id: "copied".into(),
                        author: Some("reviewer".into()),
                        body: body.clone(),
                    });
                    let copy = ReviewThreads::from_host("worker", vec![forged], None);
                    assert!(
                        copy.replied[0]
                            .worker_decline("pr", &[agent.id()])
                            .is_none()
                    );
                }
                original.comments.push(HostComment {
                    id: "worker-reply".into(),
                    author: Some("worker".into()),
                    body,
                });
                posted.push(original);
            }
            let read_back = ReviewThreads::from_host("worker", posted, None);
            let refusal = |i: usize| {
                // The step moved since: the worker that signed it is one that followed it
                // before.
                read_back.replied[i]
                    .worker_decline("pr", &[key, agent.id()])
                    .and_then(|d| d.refusal)
            };
            assert!(refusal(0).is_none());
            if granted {
                assert!(refusal(1).is_none());
            } else {
                let record = refusal(1).unwrap();
                assert_eq!(record.file, SKILL);
                assert_eq!(record.rule, WriteRule::Unnamed);
                // Even under the worker's host account the marker must match the worker
                // endpoint and pull request. A copied one is just an ordinary decline.
                for (pull, worker) in [("different PR", agent.id()), ("pr", key)] {
                    let decline = read_back.replied[1]
                        .worker_decline(pull, &[worker])
                        .unwrap();
                    assert!(decline.refusal.is_none());
                }
            }
            assert_eq!(refusal(2).unwrap().rule, WriteRule::Credentials);
            assert_eq!(refusal(3).unwrap().rule, WriteRule::ToolConfiguration);
            assert!(refusal(4).is_none());
        }
        assert_eq!(
            asks.round_grants.lock().unwrap().join("").contains(&note),
            grants.contains(&true)
        );
        agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_review_edits_its_prs_proofkin_file_and_marks_real_refusals_on_their_threads() {
        protected_rounds(&[false]).await;
    }

    #[tokio::test]
    async fn an_owner_grant_allows_one_extra_proofkin_file_only_for_that_review_round() {
        protected_rounds(&[true, false]).await;
    }

    /// A review thread on each of `paths`, from a person.
    fn threads_on(paths: &[&str]) -> reviews::ReviewThreads {
        let open = paths.iter().map(|path| reviews::HostThread {
            id: (*path).to_owned(),
            path: (*path).to_owned(),
            line: Some(1),
            comments: vec![reviews::HostComment {
                id: format!("comment-{path}"),
                author: Some("reviewer".into()),
                body: "Please change this.".into(),
            }],
            url: None,
        });
        reviews::ReviewThreads::from_host("worker", open.collect(), None)
    }

    fn fixed_answers(paths: &[&str]) -> String {
        let answers: Vec<_> = paths
            .iter()
            .map(|path| serde_json::json!({"thread_id": path, "answer": "fixed", "reply": "Done."}))
            .collect();
        serde_json::to_string(&answers).unwrap()
    }

    /// #3975: refused edits to files no thread is on count against answers of `fixed` too, and
    /// each of them is named when the round can't tell which thread needed it.
    #[tokio::test]
    async fn every_refused_edit_and_every_answer_counts_when_a_round_tells_which_thread_it_blocks()
    {
        let repo = crate::worktree::tests::repo().await;
        let judged = |paths: &[&str], refused: &[&str]| {
            let refusals = WriteRefusals::new(true);
            let workspace = Workspace::new(repo.path()).unwrap().recording(&refusals);
            for file in refused {
                assert!(workspace.check_write(file).is_some());
            }
            let found = threads_on(paths);
            let threads: Vec<_> = found.candidates.iter().collect();
            PullTask::Reviews(&threads, &[], None).answers(
                &fixed_answers(paths),
                true,
                &refusals,
                false,
            )
        };
        for (paths, refused, unplaced) in [
            (&["a.txt", "b.txt"][..], &[SKILL][..], &[SKILL][..]),
            (&["a.txt"], &[SKILL, SECRET], &[SKILL, SECRET]),
            // The thread on SECRET may have needed SKILL too, not the fixed one.
            (&[SECRET, "a.txt"], &[SECRET, SKILL], &[SKILL]),
        ] {
            let error = judged(paths, refused).err().unwrap().to_string();
            assert!(error.starts_with("Refused by policy: "), "{error}");
            for file in unplaced {
                assert!(error.contains(file), "{file}: {error}");
            }
        }
        let answers = judged(&["a.txt"], &[SKILL]).unwrap();
        assert!(answers[0].answer == Decision::Declined);
        assert_eq!(answers[0].refusal.as_ref().unwrap().file, SKILL);
    }

    /// Changes `a.txt`, is refused [`SKILL`], and says it fixed the thread on `a.txt`: at once,
    /// or, when `retried`, in a second run that doesn't try [`SKILL`] again.
    struct PartialEditor {
        retried: bool,
        runs: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl crate::llm::Executor for PartialEditor {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
            let policy = Workspace::new(&ctx.workspace)?.for_task(task);
            std::fs::write(ctx.workspace.join("a.txt"), "half a fix\n")?;
            let first = self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            if first {
                assert!(policy.check_write(SKILL).is_some());
            }
            if first && self.retried {
                return Ok(Ran::new("no answers".to_owned(), None));
            }
            Ok(Ran::new(fixed_answers(&["a.txt"]), None))
        }
    }

    /// #3975: a round whose every thread is declined, one for a refused edit, keeps none of the
    /// edits made beside it, and its answer still says which file was refused, also when an
    /// earlier attempt of the round was refused it.
    #[tokio::test]
    async fn a_policy_decline_is_kept_without_the_partial_edits_made_beside_it() {
        for retried in [false, true] {
            partial_round(retried).await;
        }
    }

    async fn partial_round(retried: bool) {
        let repo = crate::worktree::tests::repo().await;
        let head = git_in(repo.path(), &["rev-parse", "HEAD"])
            .trim()
            .to_owned();
        let worktrees = tempfile::tempdir().unwrap();
        let wt = Worktree::for_pull_request(repo.path(), worktrees.path(), "p2p/boss/1", &head)
            .await
            .unwrap();
        let mut config = crate::agent::tests::local_peer("worker");
        let model = Arc::new(PartialEditor {
            retried,
            runs: std::sync::atomic::AtomicUsize::new(0),
        });
        config.executor = Some(model.clone());
        let (agent, _events) = crate::agent::Agent::bind(config).await.unwrap();
        let mut share = ci_share(&[]);
        share.path = repo.path().to_owned();
        let key = SecretKey::generate().public();
        let signed = Evidence::new(EvidenceKind::Task, "worker", key, key, 7);
        let found = threads_on(&["a.txt"]);
        let threads: Vec<_> = found.candidates.iter().collect();
        let verified = Box::pin(agent.inner.run_pull_task(
            &key,
            7,
            Access::Full,
            &share,
            &wt,
            PullTask::Reviews(&threads, &[], None),
            "review round",
            &signed,
            &mut RetryRound::default(),
            CHECK_TIMEOUT,
            None,
        ))
        .await
        .unwrap();
        let unchanged = git_in(repo.path(), &["rev-parse", &format!("{head}^{{tree}}")]);
        assert_eq!(
            model.runs.load(std::sync::atomic::Ordering::SeqCst),
            1 + usize::from(retried)
        );
        assert_eq!(verified.tree, unchanged.trim());
        assert!(verified.answers[0].answer == Decision::Declined);
        assert_eq!(verified.answers[0].refusal.as_ref().unwrap().file, SKILL);
        drop(wt);
        agent.shutdown().await;
    }

    /// #3975: what a stopped or moved round changed in `.proofkin/` goes on only in a round that
    /// may change those files itself, from its pull request's files or its own grant.
    #[tokio::test]
    async fn work_kept_for_a_round_applies_only_the_proofkin_files_that_round_may_change() {
        let repo = crate::worktree::tests::repo().await;
        let root = repo.path();
        std::fs::create_dir_all(root.join(".proofkin/skills")).unwrap();
        std::fs::write(root.join(SKILL), "original\n").unwrap();
        git_in(root, &["add", "-Af"]);
        let commit = "-c user.name=t -c user.email=t@t commit -qm skill";
        git_in(root, &commit.split(' ').collect::<Vec<_>>());
        let head = git_in(root, &["rev-parse", "HEAD"]).trim().to_owned();
        let worktrees = tempfile::tempdir().unwrap();
        let worktree = || Worktree::for_pull_request(root, worktrees.path(), "p2p/boss/1", &head);
        let left = Arc::new(crate::worktree::Handover::default());
        let mut there = worktree().await.unwrap();
        there.hand_on(Arc::clone(&left));
        std::fs::write(there.path.join(SKILL), "edited\n").unwrap();
        left.ask();
        drop(there);
        let patch = left.take().expect("what the round changed");

        let key = SecretKey::generate().public();
        let mut config = crate::agent::tests::local_peer("worker");
        config.own.peers.push(key);
        let (agent, _events) = crate::agent::Agent::bind(config).await.unwrap();
        let asks = Arc::new(PullAsks::default());
        let url = "https://github.com/acme/app/pull/7";
        let pull = crate::pulls::retry::PullRef {
            number: 7,
            url: url.to_owned(),
        };
        let notify = Arc::new(tokio::sync::Notify::new());
        agent
            .inner
            .served
            .lock()
            .unwrap()
            .pulls
            .insert((key, 7), (pull, notify, asks.clone()));
        let opened = Opened {
            number: 7,
            url: url.to_owned(),
            state: "OPEN".to_owned(),
            existed: true,
            proof: false,
            description_note: None,
        };
        let skill = [SKILL.to_owned()];
        for (pull_changes, allow, applies) in [
            (&skill[..], &[][..], true),
            (&[], &skill, true),
            // The grant of the round that made it is over.
            (&[], &[], false),
        ] {
            let moved = crate::pulls::MovedRound {
                pending: None,
                unmatched: false,
                head: head.clone(),
                check: None,
                threads: Vec::new(),
                patch: patch.clone(),
                answer: None,
                model: None,
                provider: None,
                continued: 0,
            };
            *asks.handed.lock().unwrap() = Some(("w1".to_owned(), moved));
            let mut wt = worktree().await.unwrap();
            let carried = agent
                .inner
                .carry_round(
                    &key,
                    7,
                    &opened,
                    "review round",
                    &mut wt,
                    &head,
                    None,
                    Vec::new(),
                    (pull_changes, allow),
                    &mut CommentUpdates::default(),
                )
                .await;
            assert_eq!(carried.is_some(), applies);
            let held = std::fs::read_to_string(wt.path.join(SKILL)).unwrap();
            assert_eq!(held.trim(), if applies { "edited" } else { "original" });
        }
        agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_round_grant_cannot_open_off_limits_files_or_leave_the_proofkin_folder() {
        let repo = crate::worktree::tests::repo().await;
        let workspace = Workspace::new(repo.path()).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let absolute = outside.path().join(SKILL);
        for path in [
            SECRET,
            CONFIG,
            ".proofkin/skills/../other.md",
            ".proofkin/skills/other.md/",
            ".proofkin/skills./other.md",
            ".proofkin/skills /other.md",
            ".proofkin/skills/../.env",
            ".proofkin/../src/main.rs",
            r".proofkin\..\other\.proofkin\file",
            "../.proofkin/x.md",
            ".proofkin",
            absolute.to_str().unwrap(),
        ] {
            assert!(workspace.round_grant(path).is_err(), "{path}");
        }
    }

    /// A check of signed work, as it passed.
    fn passed_check(name: &str, command: &str) -> CheckResult {
        CheckResult {
            name: name.into(),
            command: command.into(),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1,
            output: String::new(),
            cost: None,
        }
    }

    /// Issue #3833: what timed out as a pull request opened, left to its CI, is known to a step
    /// resumed after its worker restarted: from the record made before the opening push, and
    /// from the opened pull request's and each later round's head.
    #[tokio::test]
    async fn a_resumed_pull_request_step_knows_what_timed_out_as_it_opened() {
        let repo = crate::worktree::tests::repo().await;
        let worktrees = tempfile::tempdir().unwrap();
        let root = worktrees.path().join("app");
        let branch = "p2p/boss/1";
        let key = SecretKey::generate();
        let boss = SecretKey::generate().public();
        let wt = Worktree::create(repo.path(), &root, branch).await.unwrap();
        std::fs::write(wt.path.join("a.txt"), "one\nwork\n").unwrap();
        let (worked, _) = wt.commit("Signed work").await.unwrap();
        let signed = worked.commit.clone().unwrap();
        let mut record = Evidence::new(EvidenceKind::Task, "w1", key.public(), boss, 1);
        record.git = Some(worked);
        let record = record.sign("Signed work", &key);
        let record = serde_json::to_string(&record).unwrap();
        wt.note(&signed, &record).await.unwrap();
        drop(wt);
        let ask = PullRequestAsk {
            branch: branch.into(),
            commit: signed.clone(),
            title: "Signed work".into(),
            signoffs: Vec::new(),
            reviewers: Vec::new(),
            update_off: false,
            comments_off: false,
            ci_off: false,
            ci_cancel_off: false,
            draft: false,
            labels: Vec::new(),
            retry_profile: None,
            takeover: None,
            boss_merges: false,
            people: Default::default(),
            requester_github: None,
            copilot_review: false,
            work_item: None,
            supersedes: Vec::new(),
            lessons: None,
            description: None,
        };
        let me = key.public().to_string();
        let resumed = async || {
            crate::pulls::check_own_work(repo.path(), &ask, &boss.to_string(), &me)
                .await
                .unwrap()
                .resume
        };
        let commit_on = |parent: &str| {
            let tree = format!("{parent}^{{tree}}");
            let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
            let made = ["commit-tree", "-p", parent, "-m", "Next", &tree];
            git_in(repo.path(), &[&who[..], &made[..]].concat())
                .trim()
                .to_owned()
        };
        let left = vec![CheckResult {
            exit_code: None,
            passed: false,
            timed_out_to_ci: true,
            output: "timed out after 1800s building the tests".into(),
            ..passed_check(crate::spec::CHANGED, "built-in changed")
        }];

        let wt = Worktree::for_pull_request(repo.path(), &root, branch, &signed)
            .await
            .unwrap();
        let opening = commit_on(&signed);
        let before = serde_json::to_string(&Updated {
            branch: branch.into(),
            signed: signed.clone(),
            number: 0,
            opening_timeouts: left.clone(),
        })
        .unwrap();
        wt.note_under(crate::worktree::PR_UPDATES_REF, &opening, &before)
            .await
            .unwrap();
        // Not open yet: the next try opens it, and finds what timed out at the pushed merge.
        assert!(resumed().await.is_none());
        let pushed = Updated::opening_timeouts(repo.path(), branch, &signed, &opening);
        assert_eq!(pushed.await.unwrap(), left);

        let mut head = opening;
        for at in ["opened", "a later round"] {
            Inner::record_pull_update(&wt, 7, &signed, &head)
                .await
                .unwrap();
            let resume = resumed().await.expect(at);
            assert_eq!((resume.head, resume.number), (head.clone(), 7), "{at}");
            assert_eq!(resume.opening_timeouts, left, "{at}");
            head = commit_on(&head);
        }
    }

    /// Issue #2246: a CI fix whose check that runs the whole suite timed out on the machine is
    /// tried again without it: its next try leaves the check to the pull request's CI, which
    /// verifies the fix, and says why. A timed-out check that doesn't run the whole suite, which
    /// CI may not run, is tried again as before.
    #[tokio::test]
    async fn a_ci_fix_whose_check_timed_out_tries_again_leaving_that_check_to_ci() {
        let repo = crate::worktree::tests::repo().await;
        let worktrees = tempfile::tempdir().unwrap();
        let root = worktrees.path().join("app");
        let head = git_in(repo.path(), &["rev-parse", "HEAD"])
            .trim()
            .to_owned();
        let model = Arc::new(Finisher::default());
        let mut config = crate::agent::tests::local_peer("w1");
        config.executor = Some(model.clone());
        let (agent, _events) = crate::agent::Agent::bind(config).await.unwrap();
        let slow = r#"node -e "setTimeout(() => {}, 60000)""#;
        let mut share = ci_share(&[]);
        share.path = repo.path().to_owned();
        share.checks = [("test".to_owned(), slow.to_owned())].into();
        let key = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w1", key, key, 1);
        signed.checks = vec![passed_check("test", slow)];
        let failures = [(
            FailedCheck::named("CI / build"),
            CiLog::read("fake CI failure", "the failed job's log", 1),
        )];
        let requester = SecretKey::generate().public();
        let mut retry = RetryRound::default();

        let wt = Worktree::for_pull_request(repo.path(), &root, "p2p/boss/1", &head)
            .await
            .unwrap();
        let stopped = agent
            .inner
            .run_pull_task(
                &requester,
                7,
                Access::Full,
                &share,
                &wt,
                PullTask::Ci(&failures, None, &head),
                "CI fix 1 of 2",
                &signed,
                &mut retry,
                Duration::from_secs(1),
                None,
            )
            .await
            .err()
            .expect("the check timed out");
        let stop = stopped.downcast_ref::<MachineStop>().map(|stop| &stop.0);
        assert_eq!(
            stop.map(String::as_str),
            Some("check test timed out after 1s"),
            "{stopped:#}"
        );
        assert_eq!(retry.timed_out, ["test"]);
        drop(wt);

        let wt = Worktree::for_pull_request(repo.path(), &root, "p2p/boss/1", &head)
            .await
            .unwrap();
        let fixed = agent
            .inner
            .run_pull_task(
                &requester,
                7,
                Access::Full,
                &share,
                &wt,
                PullTask::Ci(&failures, None, &head),
                "CI fix 1 of 2",
                &signed,
                &mut retry,
                Duration::from_secs(1),
                None,
            )
            .await
            .unwrap();
        assert!(
            fixed.details.contains(
                "CI verifies the fix: it runs `test` on the new head, which this round left to \
                 it (`test` timed out on this worker in the round's last try)."
            ),
            "{}",
            fixed.details
        );
        assert_eq!(model.seen.lock().unwrap().len(), 2);
        drop(wt);
        agent.shutdown().await;

        let mut e2e = passed_check("e2e", slow);
        (e2e.passed, e2e.exit_code) = (false, None);
        e2e.output = "timed out after 1s".into();
        share.checks.insert("e2e".into(), slow.into());
        let mut noted = Vec::new();
        note_timeouts(&mut noted, &[e2e], &share);
        assert!(noted.is_empty(), "{noted:?}");
    }

    /// A model that records each task's prompt, then cites the test the claims gate couldn't
    /// match, `lib::x::tests::t`, by the id CI ran it by, in `evidence/claims.json`.
    #[derive(Default)]
    struct ClaimsFixer {
        prompts: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl crate::llm::Executor for ClaimsFixer {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
            self.prompts.lock().unwrap().push(task.prompt.clone());
            let path = ctx.workspace.join("evidence").join("claims.json");
            let claims = std::fs::read_to_string(&path)?;
            std::fs::write(&path, claims.replace("lib::x::tests::t", "lib::x::t"))?;
            Ok(Ran::new("Reason: cited the test by the gate's id", None))
        }
    }

    /// Issue #2246: a CI fix whose failed check failed on CI's claims gate alone fixes the
    /// claims. Its model is told what the gate found, and its checks are the claims gate against
    /// the tests CI ran and check `changed`, which run no folder command: it leaves the
    /// folder's checks, such as its whole `test`, to CI. Its fix changes the claims alone.
    #[tokio::test]
    async fn a_fix_of_the_claims_is_checked_with_the_claims_gate_not_the_folders_checks() {
        use crate::pulls::ci::ClaimsFailure;
        use crate::pulls::claims::{CiTests, Problem};

        let repo = crate::worktree::tests::repo().await;
        let claims = serde_json::json!({"claims": [
            {"id": "C-1", "claim": "One.", "tests": ["lib::y::u"]},
            {"id": "C-2", "claim": "Two.", "tests": ["lib::x::tests::t"]},
        ]});
        std::fs::create_dir(repo.path().join("evidence")).unwrap();
        let file = repo.path().join("evidence").join("claims.json");
        std::fs::write(file, claims.to_string()).unwrap();
        git_in(repo.path(), &["add", "-A"]);
        let commit = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "claims",
        ];
        git_in(repo.path(), &commit);
        let head = git_in(repo.path(), &["rev-parse", "HEAD"])
            .trim()
            .to_owned();
        let worktrees = tempfile::tempdir().unwrap();
        let root = worktrees.path().join("app");

        let mut log = CiLog::read(
            "FAIL: 1/2 claims proven, 2/2 tests passed.",
            "the failed job's log",
            1,
        );
        log.claims = Some(ClaimsFailure {
            problems: [Problem::Test {
                claim: "C-2".into(),
                test: "lib::x::tests::t".into(),
                status: "missing".into(),
                windows: false,
            }]
            .into(),
            tests: Some(CiTests {
                windows: false,
                tests: ["lib::x::t", "lib::y::u"]
                    .into_iter()
                    .map(|test| (test.to_owned(), "ok".to_owned()))
                    .collect(),
            }),
        });
        let failures = [(FailedCheck::named("test"), log)];
        let model = Arc::new(ClaimsFixer::default());
        let mut config = crate::agent::tests::local_peer("w1");
        config.executor = Some(model.clone());
        let (agent, _events) = crate::agent::Agent::bind(config).await.unwrap();
        let never = "git grep -q never-in-this-repository";
        let mut share = ci_share(&[]);
        share.path = repo.path().to_owned();
        share.checks = [("test", never), ("claims", never)]
            .map(|(name, command)| (name.to_owned(), command.to_owned()))
            .into();
        let key = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w1", key, key, 1);
        signed.checks = vec![passed_check("test", never), passed_check("claims", never)];
        let wt = Worktree::for_pull_request(repo.path(), &root, "p2p/boss/1", &head)
            .await
            .unwrap();
        let fixed = agent
            .inner
            .run_pull_task(
                &SecretKey::generate().public(),
                7,
                Access::Full,
                &share,
                &wt,
                PullTask::Ci(&failures, None, &head),
                "CI fix 1 of 2",
                &signed,
                &mut RetryRound::default(),
                CHECK_TIMEOUT,
                None,
            )
            .await
            .unwrap();

        for expected in [
            "Checks passed: `changed`, `claims gate`.",
            "CI verifies the fix: it runs `test`, `claims` on the new head, which this round left \
             to it (a fix of the claims runs the claims gate against the tests CI ran instead).",
        ] {
            assert!(fixed.details.contains(expected), "{}", fixed.details);
        }
        let prompts = model.prompts.lock().unwrap().clone();
        let [prompt] = prompts.as_slice() else {
            panic!("one model run: {prompts:?}");
        };
        for expected in [
            "## Fix the claims of a failing pull request check\n",
            "- `lib::x::tests::t`, cited by `C-2`: CI ran the same test function as `lib::x::t`\n",
        ] {
            assert!(prompt.contains(expected), "{prompt}");
        }
        let changed = git_in(&wt.path, &["diff", "--name-only", &head, &fixed.tree]);
        assert_eq!(changed, "evidence/claims.json\n");
        drop(wt);
        agent.shutdown().await;
    }

    /// The model, reasoning effort and context window a task asked for.
    type Asked = (Option<String>, Option<String>, Option<String>);

    /// A model that records the model, reasoning effort and context window each task asks for,
    /// then does what its round asks: cites the test the claims gate couldn't match,
    /// `lib::x::tests::t`, by the id CI ran it by; fixes review thread `PRRT_1` in `README.md`;
    /// or else fixes `a.txt`.
    #[derive(Default)]
    struct Picker {
        asked: std::sync::Mutex<Vec<Asked>>,
    }

    #[async_trait::async_trait]
    impl crate::llm::Executor for Picker {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
            let asked = (
                task.model.clone(),
                task.effort.clone(),
                task.context_window.clone(),
            );
            self.asked.lock().unwrap().push(asked);
            let claims = "## Fix the claims of a failing pull request check";
            let output = if task.prompt.contains(claims) {
                let path = ctx.workspace.join("evidence").join("claims.json");
                let claims = std::fs::read_to_string(&path)?;
                std::fs::write(&path, claims.replace("lib::x::tests::t", "lib::x::t"))?;
                "Reason: cited the test by the gate's id"
            } else if task.prompt.contains("## Pull request review comments") {
                std::fs::write(ctx.workspace.join("README.md"), "Read me: fixed.\n")?;
                r#"[{"thread_id":"PRRT_1","answer":"fixed","reply":"Said what it fixes."}]"#
            } else {
                std::fs::write(ctx.workspace.join("a.txt"), "one\nfixed\n")?;
                "Reason: fixed a.txt"
            };
            Ok(Ran::new(output, task.model.clone()))
        }
    }

    /// Runs `work` as a round of the pull request at `head` of `share`'s repository, in a
    /// worktree under `root`: what its report says.
    async fn round_report(
        agent: &crate::agent::Agent,
        share: &Share,
        signed: &Evidence,
        root: &Path,
        head: &str,
        work: PullTask<'_>,
    ) -> String {
        let wt = Worktree::for_pull_request(&share.path, root, "p2p/boss/1", head)
            .await
            .unwrap();
        let done = agent
            .inner
            .run_pull_task(
                &SecretKey::generate().public(),
                7,
                Access::Full,
                share,
                &wt,
                work,
                "round 1 of 3",
                signed,
                &mut RetryRound::default(),
                CHECK_TIMEOUT,
                None,
            )
            .await
            .unwrap();
        drop(wt);
        done.details
    }

    /// Issue #2269: a pull request step's CI fix and review round each run on the model and
    /// reasoning effort their work picks among the models the peer running them offers, with
    /// the `models:` of the repository's plan conventions over the policy, and their reports
    /// say why. A fix of the claims alone runs on the cheapest small model at low effort, a fix
    /// of a failed build on the strongest model at high, on its normal context window rather
    /// than the long-context tier it offers (a task that names none runs on the largest), and a
    /// review round on its thread on the README on the docs model and effort the conventions
    /// give.
    #[tokio::test]
    async fn ci_fix_and_review_rounds_run_on_the_model_their_work_picks_among_what_the_peer_offers()
    {
        use crate::models::{Offered, Window};
        use crate::pulls::ci::ClaimsFailure;
        use crate::pulls::claims::{CiTests, Problem};

        let repo = crate::worktree::tests::repo().await;
        let claims = serde_json::json!({"claims": [
            {"id": "C-1", "claim": "One.", "tests": ["lib::y::u"]},
            {"id": "C-2", "claim": "Two.", "tests": ["lib::x::tests::t"]},
        ]});
        let conventions = "---\nmodels: docs claude-haiku-4.5 medium\n---\n";
        for (path, text) in [
            ("evidence/claims.json", claims.to_string()),
            (".proofkin/plan-conventions.md", conventions.to_owned()),
            ("README.md", "Read me.\n".to_owned()),
        ] {
            let path = repo.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        git_in(repo.path(), &["add", "-A"]);
        let commit = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "docs",
        ];
        git_in(repo.path(), &commit);
        let head = git_in(repo.path(), &["rev-parse", "HEAD"])
            .trim()
            .to_owned();
        let worktrees = tempfile::tempdir().unwrap();
        let root = worktrees.path().join("app");

        let model = Arc::new(Picker::default());
        let mut config = crate::agent::tests::local_peer("w1");
        config.executor = Some(model.clone());
        let (agent, _events) = crate::agent::Agent::bind(config).await.unwrap();
        // What w1's Copilot account offers: the strongest model, with a long-context tier, a
        // mid one and two small ones, the cheapest free.
        let offered = |id: &str, multiplier: &str| Offered {
            id: id.into(),
            name: id.into(),
            multiplier: Some(multiplier.into()),
            efforts: ["low", "medium", "high"].map(String::from).into(),
            ..Default::default()
        };
        let window = |tier: &str, tokens| Window {
            tier: tier.into(),
            tokens: Some(tokens),
        };
        let strongest = Offered {
            windows: vec![
                window("default", 200_000),
                window("long_context", 1_000_000),
            ],
            ..offered("claude-opus-5.5", "15")
        };
        let offers = vec![
            strongest,
            offered("claude-sonnet-5.5", "1"),
            offered("claude-haiku-4.5", "0.33"),
            offered("gpt-5-mini", "0"),
        ];
        agent.set_offers(Provider::Copilot, offers);
        let command = "git grep -q fixed -- a.txt README.md";
        let mut share = ci_share(&[]);
        share.path = repo.path().to_owned();
        share.checks = [("fixed".to_owned(), command.to_owned())].into();
        let key = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w1", key, key, 1);
        signed.checks = vec![passed_check("fixed", command)];

        let mut log = CiLog::read(
            "FAIL: 1/2 claims proven, 2/2 tests passed.",
            "the failed job's log",
            1,
        );
        log.claims = Some(ClaimsFailure {
            problems: [Problem::Test {
                claim: "C-2".into(),
                test: "lib::x::tests::t".into(),
                status: "missing".into(),
                windows: false,
            }]
            .into(),
            tests: Some(CiTests {
                windows: false,
                tests: ["lib::x::t", "lib::y::u"]
                    .into_iter()
                    .map(|test| (test.to_owned(), "ok".to_owned()))
                    .collect(),
            }),
        });
        let claims_alone = [(FailedCheck::named("test"), log)];
        let compile = "error: could not compile `app` (lib) due to 1 previous error";
        let build = [(
            FailedCheck::named("CI / build"),
            CiLog::read(compile, "the failed job's log", 1),
        )];
        let thread = reviews::HostThread {
            id: "PRRT_1".to_owned(),
            path: "README.md".to_owned(),
            line: Some(1),
            comments: vec![reviews::HostComment {
                id: "C_1".to_owned(),
                author: Some("alice".to_owned()),
                body: "Say what it fixes.".to_owned(),
            }],
            url: None,
        };
        let found = reviews::ReviewThreads::from_host("w", vec![thread], None);
        let threads: Vec<&ReviewThread> = found.candidates.iter().collect();

        let run = |work| round_report(&agent, &share, &signed, &root, &head, work);
        let reports = [
            run(PullTask::Ci(&claims_alone, None, &head)).await,
            run(PullTask::Ci(&build, None, &head)).await,
            run(PullTask::Reviews(&threads, &[], None)).await,
        ];
        let asked = model.asked.lock().unwrap().clone();
        let asked: Vec<(Option<&str>, Option<&str>, Option<&str>)> = asked
            .iter()
            .map(|(model, effort, context)| {
                (model.as_deref(), effort.as_deref(), context.as_deref())
            })
            .collect();
        assert_eq!(
            asked,
            [
                (Some("gpt-5-mini"), Some("low"), None),
                (Some("claude-opus-5.5"), Some("high"), Some("default")),
                (Some("claude-haiku-4.5"), Some("medium"), None),
            ]
        );
        let said = [
            "Model: `gpt-5-mini` (copilot), low reasoning, picked for a fix of the claims alone \
             (mechanical work).",
            "Model: `claude-opus-5.5` (copilot), high reasoning, picked for a fix of failed \
             checks (code work).",
            "Model: `claude-haiku-4.5` (copilot), medium reasoning, picked for review comments \
             on documentation (docs work, by the plan conventions' `models:`).",
        ];
        for (report, said) in reports.iter().zip(said) {
            assert!(report.starts_with(said), "{report}");
        }
        agent.shutdown().await;
    }

    /// What [`Reviser`] answers.
    const REVISED: &str = r#"[{"thread_id":"PRRT_1","answer":"fixed","reply":"Added the word."}]"#;

    /// A model that does what review thread `PRRT_1` asks, adding "handed" to `a.txt`, and
    /// answers that it fixed it. It counts its runs.
    #[derive(Default)]
    struct Reviser {
        runs: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl crate::llm::Executor for Reviser {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, _task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            std::fs::write(ctx.workspace.join("a.txt"), "one\nhanded\n")?;
            Ok(Ran::new(REVISED, Some("claude-opus".to_owned())))
        }
    }

    /// A model that does what review thread `PRRT_1` asks, adding "handed" to `a.txt`, adds a
    /// crate whose one unit test runs `body`, and answers that it fixed the thread.
    struct TestAdder {
        body: &'static str,
    }

    #[async_trait::async_trait]
    impl crate::llm::Executor for TestAdder {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, _task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
            let dir = &ctx.workspace;
            let manifest = "[package]\nname = \"round_timeout\"\nversion = \"0.1.0\"\n\
                            edition = \"2021\"\n\n[workspace]\n";
            std::fs::write(dir.join("Cargo.toml"), manifest)?;
            std::fs::write(dir.join(".gitignore"), "/target\nCargo.lock\n/started\n")?;
            std::fs::create_dir_all(dir.join("src"))?;
            let lib = format!(
                "#[cfg(test)]\nmod tests {{\n    #[test]\n    fn added() {{\n        {}\n    }}\n}}\n",
                self.body
            );
            std::fs::write(dir.join("src/lib.rs"), lib)?;
            std::fs::write(dir.join("a.txt"), "one\nhanded\n")?;
            Ok(Ran::new(REVISED, Some("claude-opus".to_owned())))
        }
    }

    const HANG: &str = r#"std::fs::write("started", "").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(600));"#;

    /// Run the real claims command on a one-test crate. Only the changed checkout hangs,
    /// either in its build script or in the test; the starting commit passes.
    async fn claims_timeout(build: bool) -> (CheckResult, Vec<String>, CheckComparisons) {
        let repo = crate::worktree::tests::repo().await;
        let dir = repo.path();
        for folder in ["scripts", "evidence", "src"] {
            std::fs::create_dir(dir.join(folder)).unwrap();
        }
        for (path, text) in [
            (
                "Cargo.toml",
                "[package]\nname = \"claims_timeout\"\nversion = \"0.1.0\"\n[workspace]\n",
            ),
            (
                "Cargo.lock",
                "version = 3\n[[package]]\nname = \"claims_timeout\"\nversion = \"0.1.0\"\n",
            ),
            ("src/lib.rs", "#[test]\nfn smoke() {}\n"),
            (
                "scripts/evidence.py",
                include_str!("../../scripts/evidence.py"),
            ),
            (
                "evidence/claims.json",
                r#"{"claims":[{"id":"T","area":"a","claim":"Smoke","tests":["lib::smoke"]}]}"#,
            ),
        ] {
            std::fs::write(dir.join(path), text).unwrap();
        }
        crate::worktree::tests::commit_all(dir, &dir.join("hooks"), "passing claims").await;
        let (base, prefix) = Worktree::check_base(dir).await.unwrap();
        let (file, function) = if build {
            ("build.rs", "fn main()")
        } else {
            ("src/lib.rs", "#[test]\nfn smoke()")
        };
        std::fs::write(dir.join(file), format!("{function} {{ {HANG} }}")).unwrap();

        let mut share = ci_share(&["claims"]);
        share.path = dir.to_owned();
        let python = if cfg!(windows) { "python" } else { "python3" };
        let command = format!("{python} scripts/evidence.py --no-gates --cargo-test");
        let name = "claims".to_owned();
        share.checks.insert(name.clone(), command.clone());
        let (agent, _events) = crate::agent::Agent::bind(crate::agent::tests::local_peer("w1"))
            .await
            .unwrap();
        let mut comparisons = CheckComparisons::default();
        let timeout = Duration::from_secs(60);
        let requester = SecretKey::generate().public();
        let checks = [(&name, Some(&command))];
        let check = agent.inner.run_task_checks(
            &requester,
            1,
            dir,
            &checks,
            (1, 1),
            timeout,
            None,
            Some(CheckBaseline {
                share: &share,
                start: Some((&base, &prefix)),
                passed: None,
                defer_to_ci: true,
                pull_request_ci: true,
                tests_in_ci: ci_runs_tests(&share, dir, &[]),
                timeouts_to_ci: true,
                comparisons: &mut comparisons,
                caused: None,
                limit_from_history: false,
                message: None,
            }),
        );
        let (mut results, notes) = {
            tokio::pin!(check);
            tokio::select! {
                done = &mut check => panic!("claims ended before the sleep: {done:?}"),
                () = async {
                    while !dir.join("started").exists() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                } => {
                    tokio::time::pause();
                    tokio::time::advance(timeout).await;
                    tokio::time::resume();
                    check.await
                }
            }
        };
        agent.shutdown().await;
        (results.remove(0), notes, comparisons)
    }

    #[tokio::test]
    async fn a_claims_build_timeout_leaves_the_tests_to_ci_without_running_the_base() {
        if check_slots::private_home().await.is_none() {
            return;
        }
        let (result, notes, mut comparisons) = claims_timeout(true).await;
        assert!(comparisons.is_empty() && notes.is_empty(), "{notes:?}");
        assert!(!result.passed && !result.fails_without_change);
        assert!(result.timed_out_for_ci() && !result.blocks(true));
        assert_eq!(
            result.stop_reason().as_deref(),
            Some("check claims timed out after 60s building the tests")
        );
        let line = result.line(true);
        assert!(line.contains("timed out building the tests"), "{line}");
        assert!(
            line.contains("the claims' tests didn't build in time on this worker; CI decides"),
            "{line}"
        );
        assert_eq!(
            crate::llm::timing::check_split(&result.output, result.millis),
            Some((result.millis, 0))
        );
        let key = SecretKey::generate();
        let mut record = Evidence::new(EvidenceKind::Task, "w1", key.public(), key.public(), 1);
        record.record_step_checks(vec![result.clone()], Vec::new());
        assert_eq!(record.left_to_ci, ["claims"]);
        assert!(!record.checks_passed());
        let summary = record.summary_deferring(true);
        assert!(
            summary.contains("timed out building the tests"),
            "{summary}"
        );
        let signed = record.sign(&summary, &key);
        signed.verify_self(&summary).unwrap();
        assert_eq!(
            timed_out_note(&signed.checks).as_deref(),
            Some("the claims' tests didn't build in time on this worker; CI decides.")
        );

        let share = ci_share(&[]);
        let mut strict = result;
        let baseline = CheckBaseline {
            share: &share,
            start: None,
            passed: None,
            defer_to_ci: true,
            pull_request_ci: false,
            tests_in_ci: false,
            timeouts_to_ci: true,
            comparisons: &mut comparisons,
            caused: None,
            limit_from_history: false,
            message: None,
        };
        assert!(!baseline.needs_comparison(&mut strict));
        assert!(strict.blocks(true), "no CI runs these tests");
        strict.exit_code = Some(1);
        assert!(baseline.needs_comparison(&mut strict), "a build failure");
    }

    #[tokio::test]
    async fn a_claims_test_timeout_after_building_still_runs_the_base() {
        if check_slots::private_home().await.is_none() {
            return;
        }
        let (result, notes, comparisons) = claims_timeout(false).await;
        assert_eq!(comparisons.len(), 1);
        assert_eq!(notes, ["claims passes on this worker without the change"]);
        assert!(result.blocks(true) && !result.deferred(), "{result:?}");
        assert_eq!(
            result.stop_reason().as_deref(),
            Some("check claims timed out after 60s running the tests")
        );
        assert!(result.line(true).contains("timed out running the tests"));
        let (build, run) = crate::llm::timing::check_split(&result.output, result.millis).unwrap();
        assert!(build > 0 && run > 0, "{result:?}");
    }

    /// A step's check of its change's browser tests is told the commit the step started from, so
    /// that it doesn't count what an earlier step changed. The test it chooses for the changed
    /// page file fails with and without the change; on the starting commit it would choose none
    /// and pass, which mustn't be taken for passing without the change.
    #[tokio::test]
    async fn a_steps_e2e_check_is_told_the_steps_start_and_isnt_said_to_pass_without_the_change() {
        let repo = crate::worktree::tests::repo().await;
        let dir = repo.path();
        let base = "console.log(`base ${process.env.E2E_BASE ?? \"none\"}`);\n";
        let chooses = "import { readFileSync } from \"node:fs\";\n\
            process.exit(readFileSync(\"page.js\", \"utf8\") === \"start\" ? 0 : 1);\n";
        std::fs::write(dir.join("e2e-changed.mjs"), format!("{base}{chooses}")).unwrap();
        std::fs::write(dir.join("other.mjs"), format!("{base}process.exit(1);\n")).unwrap();
        std::fs::write(dir.join("page.js"), "start").unwrap();
        crate::worktree::tests::commit_all(dir, &dir.join("hooks"), "an earlier step").await;
        std::fs::write(dir.join("page.js"), "changed").unwrap();
        let (base, prefix) = Worktree::check_base(dir).await.unwrap();
        let mut share = ci_share(&[]);
        share.path = dir.to_owned();
        let (agent, _events) = crate::agent::Agent::bind(crate::agent::tests::local_peer("w1"))
            .await
            .unwrap();
        let commands =
            ["e2e-changed", "other"].map(|name| (name.to_owned(), format!("node {name}.mjs")));
        let checks = commands
            .each_ref()
            .map(|(name, command)| (name, Some(command)));
        let (results, notes) = agent
            .inner
            .run_task_checks(
                &SecretKey::generate().public(),
                1,
                dir,
                &checks,
                (1, 1),
                CHECK_TIMEOUT,
                None,
                Some(CheckBaseline {
                    share: &share,
                    start: Some((&base, &prefix)),
                    passed: None,
                    defer_to_ci: false,
                    pull_request_ci: false,
                    tests_in_ci: false,
                    timeouts_to_ci: false,
                    comparisons: &mut CheckComparisons::default(),
                    caused: None,
                    limit_from_history: false,
                    message: None,
                }),
            )
            .await;
        agent.shutdown().await;
        for (i, said) in [format!("base {base}"), "base none".to_owned()]
            .iter()
            .enumerate()
        {
            assert!(!results[i].passed, "{:?}", results[i]);
            assert!(results[i].output.contains(said), "{:?}", results[i]);
        }
        assert!(!results[0].fails_without_change && results[1].fails_without_change);
        assert_eq!(
            notes[0],
            "could not check whether e2e-changed fails without the change: it chooses its \
             browser tests by what the change touches"
        );
        assert!(notes[1].ends_with("base none"), "{notes:?}");
    }

    /// A review round on `PRRT_1` whose only check is `changed`, running the test it added. This
    /// worker recorded in its home that the test took `earlier` milliseconds, if given.
    async fn changed_round(
        body: &'static str,
        ci: &[&str],
        earlier: Option<(&Path, u64)>,
    ) -> Result<VerifiedPullTask> {
        let repo = crate::worktree::tests::repo().await;
        if let Some((home, millis)) = earlier {
            let folder = crate::changed_tests::times_folder(repo.path()).await;
            let took = [("src/lib.rs", "tests::added", millis)];
            let run = crate::check_history::testing::tests_took(&took);
            crate::check_history::TestTimes::record(home, &folder, run, |_| true).unwrap();
        }
        let worktrees = tempfile::tempdir().unwrap();
        let root = worktrees.path().join("app");
        let head = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        let head = String::from_utf8(head.stdout).unwrap().trim().to_owned();
        let mut share = ci_share(ci);
        share.path = repo.path().to_owned();
        assert_eq!(ci_runs_tests(&share, repo.path(), &[]), !ci.is_empty());
        let mut config = crate::agent::tests::local_peer("w1");
        config.executor = Some(Arc::new(TestAdder { body }));
        let (agent, _events) = crate::agent::Agent::bind(config).await.unwrap();
        let thread = reviews::HostThread {
            id: "PRRT_1".to_owned(),
            path: "a.txt".to_owned(),
            line: Some(1),
            comments: vec![reviews::HostComment {
                id: "C_1".to_owned(),
                author: Some("alice".to_owned()),
                body: "Say that it was handed on.".to_owned(),
            }],
            url: None,
        };
        let found = reviews::ReviewThreads::from_host("w", vec![thread], None);
        let threads: Vec<&ReviewThread> = found.candidates.iter().collect();
        let signer = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w1", signer, signer, 1);
        signed.checks = vec![passed_check(crate::spec::CHANGED, "built-in changed")];
        let wt = Worktree::for_pull_request(repo.path(), &root, "p2p/boss/1", &head)
            .await
            .unwrap();
        let timeout = Duration::from_secs(60);
        let requester = SecretKey::generate().public();
        let mut retry = RetryRound::default();
        let round = agent.inner.run_pull_task(
            &requester,
            7,
            Access::Full,
            &share,
            &wt,
            PullTask::Reviews(&threads, &[], None),
            "review round 1 of 3",
            &signed,
            &mut retry,
            timeout,
            None,
        );
        tokio::pin!(round);
        // Give Cargo real time to build. Advance the check's deadline only once the
        // generated test is actually running, not during the build or the slot wait.
        let started = wt.path.join("started");
        let done = tokio::select! {
            done = &mut round => {
                assert_ne!(body, HANG, "round ended before the test hung");
                done
            }
            () = async {
                while !started.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }, if body == HANG => {
                tokio::time::pause();
                tokio::time::advance(timeout).await;
                tokio::time::resume();
                round.await
            }
        };
        agent.shutdown().await;
        done
    }

    /// Issue #3365: a review round whose check `changed` times out on this worker, on a pull
    /// request whose CI runs the folder's tests, leaves it to that CI, as a step does (#2790):
    /// it keeps its checked work, which it then pushes, and its report and its reply to the
    /// thread it fixed say "`changed` timed out on this worker; CI decides".
    #[tokio::test]
    async fn a_review_rounds_changed_timeout_is_left_to_pull_request_ci_that_runs_the_tests() {
        if check_slots::private_home().await.is_none() {
            return;
        }
        let note = "`changed` timed out on this worker; CI decides.";
        let left = changed_round(HANG, &["test"], None).await.unwrap();
        assert!(left.unverified.is_none());
        assert!(left.details.contains(note), "{}", left.details);
        assert!(
            left.answers.len() == 1 && left.answers[0].answer == Decision::Fixed,
            "the round keeps its fix, for its push"
        );
        assert_eq!(left.answers[0].reply, format!("Added the word. {note}"));
    }

    /// Issue #4668: a review round leaves tests this worker recorded as too long to the pull
    /// request's CI that runs them, without running them, and its report and reply say so. Where
    /// no CI runs them, it runs them.
    #[tokio::test]
    async fn a_review_round_leaves_tests_known_to_be_too_long_to_pull_request_ci() {
        let Some(home) = check_slots::private_home().await else {
            return;
        };
        let body = "panic!(\"it ran\");";
        let long = Some((home.as_path(), 40 * 60_000));
        let left = changed_round(body, &["test"], long).await.unwrap();
        assert!(left.unverified.is_none());
        let details = &left.details;
        assert!(
            details.contains("Check changed: left to CI: changed selects 1 of 1 tests")
                && details.contains("an estimated 40 min on this worker")
                && details.contains("No checks ran locally.")
                && !details.contains("Checks passed"),
            "{details}"
        );
        assert_eq!(
            left.answers[0].reply,
            "Added the word. `changed` left its tests to CI; CI decides."
        );

        let ran = changed_round(body, &[], long).await;
        let failed = format!("{:#}", ran.map(|done| done.details).unwrap_err());
        assert!(failed.contains("changed"), "{failed}");
    }

    #[tokio::test]
    async fn a_review_rounds_failing_changed_test_is_not_left_to_ci() {
        if check_slots::private_home().await.is_none() {
            return;
        }
        let failed = changed_round("panic!(\"it fails\");", &["test"], None)
            .await
            .map(|done| done.details)
            .unwrap_err();
        assert!(!failed.is::<MachineStop>(), "{failed:#}");
        let failed = format!("{failed:#}");
        assert!(failed.contains("changed"), "{failed}");
        assert!(!failed.contains("CI decides"), "{failed}");
    }

    #[tokio::test]
    async fn a_review_rounds_changed_timeout_stops_the_try_without_test_ci() {
        if check_slots::private_home().await.is_none() {
            return;
        }
        let stopped = changed_round(HANG, &[], None)
            .await
            .map(|done| done.details)
            .unwrap_err();
        let why = stopped
            .downcast_ref::<MachineStop>()
            .map(|stop| stop.0.clone())
            .unwrap_or_default();
        assert!(
            why.starts_with("check changed timed out after "),
            "{stopped:#}"
        );
    }

    /// Awaits `check`, which times out after `timeout`, moving the clock on to its deadline only
    /// once [`HANG`] runs in `dir`: never during the build, which the next build can fail after
    /// when it is ended midway.
    async fn time_out_once_hung<T>(
        check: impl Future<Output = T>,
        dir: &Path,
        timeout: Duration,
    ) -> T {
        let started = dir.join("started");
        tokio::pin!(check);
        tokio::select! {
            _ = &mut check => panic!("the check ended before the test hung"),
            () = async {
                while !started.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => {
                tokio::time::pause();
                tokio::time::advance(timeout).await;
                tokio::time::resume();
                check.await
            }
        }
    }

    /// Issue #3365: a review round's merge of its base right before its push leaves a check
    /// changed that times out on this worker to the pull request's CI that runs the folder's
    /// tests, as the round's own checks do, and says so; the merge of a CI fix or an update
    /// round stops its try on it, as before.
    #[tokio::test]
    async fn a_review_rounds_merge_before_its_push_leaves_a_changed_timeout_to_ci() {
        if check_slots::private_home().await.is_none() {
            return;
        }
        let repo = crate::worktree::tests::repo().await;
        // The base has a crate with three tests, so that the one test the merge adds is too
        // few to leave to the pull request's CI without running it.
        let dir = repo.path();
        let manifest = "[package]\nname = \"merge_timeout\"\nversion = \"0.1.0\"\n\
                        edition = \"2021\"\n\n[workspace]\n";
        std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        std::fs::write(dir.join(".gitignore"), "/target\nCargo.lock\n/started\n").unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn one() -> u32 {\n    1\n}\n").unwrap();
        let many = "#[test]\nfn a() {}\n\n#[test]\nfn b() {}\n\n#[test]\nfn c() {}\n";
        std::fs::write(dir.join("tests/many.rs"), many).unwrap();
        crate::worktree::tests::commit_all(dir, &dir.join("hooks"), "crate").await;
        let worktrees = tempfile::tempdir().unwrap();
        let root = worktrees.path().join("app");
        let head = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        let head = String::from_utf8(head.stdout).unwrap().trim().to_owned();
        let mut share = ci_share(&["test"]);
        share.path = dir.to_owned();
        let (agent, _events) = crate::agent::Agent::bind(crate::agent::tests::local_peer("w1"))
            .await
            .unwrap();
        let signer = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w1", signer, signer, 1);
        signed.checks = vec![passed_check(crate::spec::CHANGED, "built-in changed")];
        let wt = Worktree::for_pull_request(dir, &root, "p2p/boss/1", &head)
            .await
            .unwrap();
        assert!(ci_runs_tests(&share, &wt.path, &[]));
        // The merge adds a test that hangs.
        let lib = format!(
            "pub fn one() -> u32 {{\n    1\n}}\n\n#[cfg(test)]\nmod tests {{\n    #[test]\n    \
             fn added() {{\n        {HANG}\n    }}\n}}\n"
        );
        std::fs::write(wt.path.join("src/lib.rs"), lib).unwrap();
        let id = SecretKey::generate().public();
        let timeout = Duration::from_secs(60);
        let note = "`changed` timed out on this worker; CI decides.";

        let mut retry = RetryRound::default();
        let check = agent.inner.check_clean_merge(
            &id,
            7,
            Access::Full,
            &share,
            &wt,
            &signed,
            &head,
            None,
            &mut retry,
            timeout,
            MergeTimeout::LeaveToCi,
        );
        let left = time_out_once_hung(check, &wt.path, timeout).await.unwrap();
        assert!(left.unverified.is_none());
        assert_eq!(timed_out_note(&left.timed_out).as_deref(), Some(note));
        let ran = left.ran.unwrap_or_default();
        assert!(ran.ends_with(note), "{ran}");

        std::fs::remove_file(wt.path.join("started")).unwrap();
        let mut retry = RetryRound::default();
        let check = agent.inner.check_clean_merge(
            &id,
            7,
            Access::Full,
            &share,
            &wt,
            &signed,
            &head,
            None,
            &mut retry,
            timeout,
            MergeTimeout::WaitForLoad,
        );
        let stopped = time_out_once_hung(check, &wt.path, timeout)
            .await
            .map(|checked| checked.ran)
            .unwrap_err();
        assert!(retry.check_timeout);
        let why = stopped
            .downcast_ref::<MachineStop>()
            .map(|stop| stop.0.clone())
            .unwrap_or_default();
        assert!(
            why.starts_with("check changed timed out after "),
            "{stopped:#}"
        );
        drop(wt);
        agent.shutdown().await;
    }

    /// Issue #4668: what a round says of its merge's checks doesn't name a check changed that
    /// left its tests to the pull request's CI as one that ran, and says when it ran no test, or
    /// only those of what the merge changed.
    #[test]
    fn a_merges_note_says_what_check_changed_really_ran() {
        let note = |run: &[&str], output: &str| {
            let run: Vec<String> = run.iter().map(|name| (*name).to_owned()).collect();
            let mut results: Vec<CheckResult> = run
                .iter()
                .map(|name| CheckResult {
                    output: output.to_owned(),
                    ..passed_check(name, name)
                })
                .collect();
            let mut left = Vec::new();
            let note = merge_checked_note(&run, &mut results, &mut left);
            assert_eq!(results.len() + left.len(), run.len());
            (note, left)
        };
        let changed = crate::spec::CHANGED;
        let why = format!("{}3 of 50 tests.", crate::changed_tests::LEFT_TO_CI);
        assert_eq!(
            note(&[changed], &why),
            (
                format!("No check ran on the merge on this worker. Check changed: {why}"),
                vec![changed.to_owned()]
            )
        );
        assert_eq!(
            note(&["fmt", changed], &why).0,
            format!("Checked the merge on this worker with `fmt`. Check changed: {why}")
        );
        let none = "Ran no test: the merge of the base changed no file with the change's tests.";
        let since = "Selected only what the merge of the base changed since `0123`.";
        assert_eq!(
            note(&[changed], &format!("{none}\n{since}\nMore.")),
            (
                format!(
                    "Checked the merge on this worker with `changed`. Check changed: {none} {since}"
                ),
                Vec::new()
            )
        );
        assert_eq!(
            note(
                &[changed],
                "Ran the 1 test the change adds or edits: `adds`."
            )
            .0,
            "Checked the merge on this worker with `changed`."
        );
    }

    /// Issue #4668: a merge before a round's push has check changed select from what the merge
    /// changed only when it passed in this round on the tree the base was merged into, with
    /// each Rust file of the pull request's change, and its own pass then counts for the next
    /// merge.
    #[tokio::test]
    async fn a_merge_into_a_tree_changed_passed_on_checks_only_what_the_merge_changed() {
        let repo = crate::worktree::tests::repo().await;
        let dir = repo.path();
        let hooks = dir.join("hooks");
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap();
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{args:?}: {error}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let manifest = "[package]\nname = \"merge_after_pass\"\nversion = \"0.1.0\"\n\
                        edition = \"2021\"\n\n[workspace]\n";
        std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        std::fs::write(dir.join(".gitignore"), "/target\nCargo.lock\n").unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let lib = "pub fn one() -> u32 {\n    1\n}\n";
        std::fs::write(dir.join("src/lib.rs"), lib).unwrap();
        crate::worktree::tests::commit_all(dir, &hooks, "crate").await;
        let start = git(dir, &["rev-parse", "HEAD"]);
        std::fs::write(dir.join("src/lib.rs"), format!("//! Theirs.\n\n{lib}")).unwrap();
        crate::worktree::tests::commit_all(dir, &hooks, "base").await;
        let base = git(dir, &["rev-parse", "HEAD"]);

        let worktrees = tempfile::tempdir().unwrap();
        let root = worktrees.path().join("app");
        let mut wt = Worktree::for_pull_request(dir, &root, "p2p/boss/1", &start)
            .await
            .unwrap();
        // The change has a test in a file the merge doesn't touch, which fails if it runs.
        // The pull request had that file before the round, whose fix is in the library.
        let fails = "#[test]\nfn fails() {\n    panic!();\n}\n";
        std::fs::create_dir_all(wt.path.join("tests")).unwrap();
        std::fs::write(wt.path.join("tests/apart.rs"), fails).unwrap();
        git(&wt.path, &["add", "-A"]);
        git(&wt.path, &["commit", "-q", "--no-verify", "-m", "earlier"]);
        let earlier = git(&wt.path, &["rev-parse", "HEAD"]);
        let unit = "\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn added() {}\n}\n";
        std::fs::write(wt.path.join("src/lib.rs"), format!("{lib}{unit}")).unwrap();
        git(&wt.path, &["commit", "-q", "--no-verify", "-am", "change"]);
        let on = git(&wt.path, &["rev-parse", "HEAD"]);
        let tree = git(&wt.path, &["rev-parse", "HEAD^{tree}"]);
        let merge = wt.merge_base_into(&on, &base, "Merge main").await.unwrap();
        assert!(matches!(merge, BaseMerge::Merged(_)));

        let mut share = ci_share(&["test"]);
        share.path = dir.to_owned();
        let (agent, _events) = crate::agent::Agent::bind(crate::agent::tests::local_peer("w1"))
            .await
            .unwrap();
        let signer = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w1", signer, signer, 1);
        signed.checks = vec![passed_check(crate::spec::CHANGED, "built-in changed")];
        let id = SecretKey::generate().public();
        // A pass on only the round's own change says nothing of the earlier file's tests.
        for (from, passed) in [(None, false), (Some(&earlier), false), (Some(&start), true)] {
            let mut retry = RetryRound::default();
            retry.passed_trees.extend(from.map(|from| PassedTree {
                from: from.clone(),
                tree: tree.clone(),
            }));
            let mut trees = retry.passed_trees.clone();
            let checked = agent
                .inner
                .check_clean_merge(
                    &id,
                    7,
                    Access::Full,
                    &share,
                    &wt,
                    &signed,
                    &base,
                    Some(&on),
                    &mut retry,
                    crate::evidence::CHECK_TIMEOUT,
                    MergeTimeout::LeaveToCi,
                )
                .await
                .unwrap();
            assert_eq!(checked.unverified.is_none(), passed, "{:?}", retry.failures);
            let ran = checked.ran.unwrap_or_default();
            let since = "Selected only what the merge of the base changed since `";
            assert_eq!(ran.contains(since), passed, "{ran}");
            trees.extend(passed.then(|| PassedTree {
                from: base.clone(),
                tree: git(&wt.path, &["rev-parse", "HEAD^{tree}"]),
            }));
            assert_eq!(retry.passed_trees, trees);
        }
        drop(wt);
        agent.shutdown().await;
    }

    /// Issue #4668: when an update round's merge fails a check and leaves `changed` to the pull
    /// request's CI, the fix commit's round runs `changed` again, so it isn't told that it is
    /// left. When it is left once more, the round's report says so, and neither the report nor
    /// the commit status names it as passed.
    #[tokio::test]
    async fn an_update_rounds_fix_commit_names_only_the_checks_that_passed() {
        let Some(home) = check_slots::private_home().await else {
            return;
        };
        let repo = crate::worktree::tests::repo().await;
        let dir = repo.path();
        let hooks = dir.join("hooks");
        let head = |dir: &Path| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let start = head(dir);
        std::fs::write(dir.join("main.txt"), "main\n").unwrap();
        crate::worktree::tests::commit_all(dir, &hooks, "base").await;
        let base = head(dir);
        let worktrees = tempfile::tempdir().unwrap();
        let root = worktrees.path().join("app");
        let mut wt = Worktree::for_pull_request(dir, &root, "p2p/boss/1", &start)
            .await
            .unwrap();
        // The pull request breaks check `word`, which passes at the base, and adds a test this
        // worker knows to be too long.
        let manifest = "[package]\nname = \"update_fix\"\nversion = \"0.1.0\"\n\
                        edition = \"2021\"\n\n[workspace]\n";
        let lib = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn added() {}\n}\n";
        std::fs::create_dir_all(wt.path.join("src")).unwrap();
        for (file, text) in [
            ("Cargo.toml", manifest),
            ("src/lib.rs", lib),
            ("a.txt", "broken\n"),
        ] {
            std::fs::write(wt.path.join(file), text).unwrap();
        }
        crate::worktree::tests::commit_all(&wt.path, &hooks, "change").await;
        let on = head(&wt.path);
        let merge = wt.merge_base_into(&on, &base, "Merge main").await.unwrap();
        assert!(matches!(merge, BaseMerge::Merged(_)));
        let folder = crate::changed_tests::times_folder(dir).await;
        let took = [("src/lib.rs", "tests::added", 40 * 60_000)];
        let run = crate::check_history::testing::tests_took(&took);
        crate::check_history::TestTimes::record(&home, &folder, run, |_| true).unwrap();

        let word = "git grep -q one -- a.txt";
        let mut share = ci_share(&["test"]);
        share.path = dir.to_owned();
        share.checks.insert("word".to_owned(), word.to_owned());
        let signer = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w1", signer, signer, 1);
        signed.checks = vec![
            passed_check("word", word),
            passed_check(crate::spec::CHANGED, "built-in changed"),
        ];
        let mut config = crate::agent::tests::local_peer("w1");
        config.executor = Some(Arc::new(Reviser::default()));
        let (agent, _events) = crate::agent::Agent::bind(config).await.unwrap();
        let id = SecretKey::generate().public();
        let checked = agent
            .inner
            .check_clean_merge(
                &id,
                7,
                Access::Full,
                &share,
                &wt,
                &signed,
                &base,
                None,
                &mut RetryRound::default(),
                CHECK_TIMEOUT,
                MergeTimeout::Stop,
            )
            .await
            .unwrap();
        // The merge's own report says that it left the check.
        assert!(checked.left.unwrap().contains("`changed`"));
        let unverified = checked.unverified.expect("the merge fails `word`");
        let update = unverified.update.as_ref().unwrap();
        assert_eq!(update.run, ["word", "changed"]);
        assert!(update.left.is_empty(), "{:?}", update.left);

        let fixed = agent
            .inner
            .run_pull_task(
                &id,
                7,
                Access::Full,
                &share,
                &wt,
                PullTask::Fix("main", &unverified),
                "update with main",
                &signed,
                &mut RetryRound::default(),
                CHECK_TIMEOUT,
                None,
            )
            .await
            .unwrap();
        let details = &fixed.details;
        assert!(
            details.contains("Checks passed: `word`.")
                && details.contains("Check changed: left to CI: changed selects 1 of 1 tests"),
            "{details}"
        );
        assert_eq!(
            fixed_merge_status("main", &fixed.passed),
            "Merged main; word passed after a fix commit"
        );
        assert_eq!(
            fixed_merge_status("main", &[]),
            "Merged main with a fix commit"
        );
        drop(wt);
        agent.shutdown().await;
    }

    /// Issue #1600: a review round its requester stops to move the step while it runs hands
    /// what it changed and hadn't committed to the peer the step moves to, which applies it
    /// and runs the round's checks on it rather than starting the round over. On w1, the
    /// round's model fixed the thread and its slow check runs when the step moves: as a
    /// `TaskCancel` does, the round is asked to hand on its work, then stopped. w2's round on
    /// the same head applies that work before its checks run (they pass only with it), and
    /// answers the thread as w1's model did, without running its own model.
    #[tokio::test]
    async fn a_moved_review_round_hands_its_changes_to_the_new_peer_which_checks_them_applied() {
        let repo = crate::worktree::tests::repo().await;
        let worktrees = tempfile::tempdir().unwrap();
        let root = worktrees.path().join("app");
        let head = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        let head = String::from_utf8(head.stdout).unwrap().trim().to_owned();
        let worktree = || Worktree::for_pull_request(repo.path(), &root, "p2p/boss/1", &head);
        let thread = reviews::HostThread {
            id: "PRRT_1".to_owned(),
            path: "a.txt".to_owned(),
            line: Some(1),
            comments: vec![reviews::HostComment {
                id: "C_1".to_owned(),
                author: Some("alice".to_owned()),
                body: "Say that it was handed on.".to_owned(),
            }],
            url: None,
        };
        let found = reviews::ReviewThreads::from_host("w", vec![thread], None);
        let threads: Vec<&ReviewThread> = found.candidates.iter().collect();
        let key = reviews::review_key(&threads);
        let requester = SecretKey::generate().public();
        let url = "https://github.com/acme/app/pull/7";
        let opened = Opened {
            number: 7,
            url: url.to_owned(),
            state: "OPEN".to_owned(),
            existed: true,
            proof: false,
            description_note: None,
        };
        let check = "git grep -q handed -- a.txt";
        let signer = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w1", signer, signer, 1);
        signed.checks = vec![CheckResult {
            name: "handed".into(),
            command: check.into(),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1,
            output: String::new(),
            cost: None,
        }];
        let round = "review round 1 of 3";
        // Each peer follows the step's pull request with its own model, and its own command
        // for the check.
        let peer = |name: &str| {
            let model = Arc::new(Reviser::default());
            let mut config = crate::agent::tests::local_peer(name);
            config.executor = Some(model.clone());
            (config, model)
        };
        let serve = |agent: &crate::agent::Agent| {
            let asks = Arc::new(PullAsks::default());
            let pull = crate::pulls::retry::PullRef {
                number: 7,
                url: url.to_owned(),
            };
            let notify = Arc::new(tokio::sync::Notify::new());
            let mut served = agent.inner.served.lock().unwrap();
            served
                .pulls
                .insert((requester, 7), (pull, notify, Arc::clone(&asks)));
            asks
        };
        let share = |command: String| {
            let mut share = ci_share(&[]);
            share.path = repo.path().to_owned();
            share.checks = [("handed".to_owned(), command)].into();
            share
        };

        // On w1, the round's model fixed the thread, and its check, slow there, runs.
        let (config, model1) = peer("w1");
        let (w1, _events1) = crate::agent::Agent::bind(config).await.unwrap();
        let asks1 = serve(&w1);
        let slow = if cfg!(windows) {
            "powershell -NoProfile -Command Start-Sleep 120"
        } else {
            "sleep 120"
        };
        let share1 = share(format!("{check} && {slow}"));
        let mut wt = worktree().await.unwrap();
        let carried = w1
            .inner
            .carry_round(
                &requester,
                7,
                &opened,
                round,
                &mut wt,
                &head,
                None,
                key.clone(),
                (&[], &[]),
                &mut CommentUpdates::default(),
            )
            .await;
        assert!(carried.is_none(), "nothing was handed on to w1");
        let (inner1, share1, on, signed1) = (&w1.inner, &share1, &threads[..], &signed);
        // The round's worktree goes when it stops, as a stopped task's does.
        let running = async move {
            let mut retry = RetryRound::default();
            let work = PullTask::Reviews(on, &[], None);
            let done = inner1
                .run_pull_task(
                    &requester,
                    7,
                    Access::Full,
                    share1,
                    &wt,
                    work,
                    round,
                    signed1,
                    &mut retry,
                    CHECK_TIMEOUT,
                    None,
                )
                .await;
            done.map(|done| done.details)
        };
        let checking = async {
            while w1
                .inner
                .last_progress
                .lock()
                .unwrap()
                .get(&(requester, 7))
                .is_none_or(|progress| progress.phase != Phase::Checking)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            asks1.hand_on_round();
        };
        tokio::select! {
            ended = running => panic!("w1's round ended before the step moved: {ended:?}"),
            () = checking => {}
        }
        let moved = asks1.moved_round().expect("w1's round hands on its work");
        assert_eq!(model1.runs.load(Ordering::SeqCst), 1);
        assert_eq!(
            (moved.head.as_str(), moved.check.as_deref(), &moved.threads),
            (head.as_str(), None, &key)
        );
        assert_eq!(moved.answer.as_deref(), Some(REVISED));
        assert!(moved.patch.contains("+handed"), "{}", moved.patch);

        // w2 takes the step over with it: its round on the same head applies w1's work, and
        // its checks pass on that, without its model.
        let (config, model2) = peer("w2");
        let (w2, _events2) = crate::agent::Agent::bind(config).await.unwrap();
        let asks2 = serve(&w2);
        *asks2.handed.lock().unwrap() = Some(("w1".to_owned(), moved));
        let mut wt = worktree().await.unwrap();
        let carried = w2
            .inner
            .carry_round(
                &requester,
                7,
                &opened,
                round,
                &mut wt,
                &head,
                None,
                key.clone(),
                (&[], &[]),
                &mut CommentUpdates::default(),
            )
            .await;
        assert!(carried.is_some(), "w2's round goes on with w1's work");
        let mut retry = RetryRound::default();
        let done = w2
            .inner
            .run_pull_task(
                &requester,
                7,
                Access::Full,
                &share(check.to_owned()),
                &wt,
                PullTask::Reviews(&threads, &[], None),
                round,
                &signed,
                &mut retry,
                CHECK_TIMEOUT,
                carried,
            )
            .await
            .unwrap();
        assert_eq!(
            model2.runs.load(Ordering::SeqCst),
            0,
            "w2's model didn't run"
        );
        assert!(
            done.details.contains(
                "It went on with the work w1 handed on when the step moved here. Checks \
                 passed: `handed`."
            ),
            "{}",
            done.details
        );
        assert!(done.answers.len() == 1 && done.answers[0].answer == Decision::Fixed);
        assert_eq!(done.answers[0].reply, "Added the word.");
        assert_eq!(
            std::fs::read_to_string(wt.path.join("a.txt")).unwrap(),
            "one\nhanded\n"
        );
        drop(wt);
        w1.shutdown().await;
        w2.shutdown().await;
    }

    /// A model whose first `timeouts` runs each add a line to `a.txt` and a file `b<run>.txt`
    /// (or, without `edits`, change nothing) and then time out as a Copilot run does at its
    /// limit, without waiting for it. Its later runs wait for `gate`, if any, then finish the
    /// fix in `a.txt`. It records each run's prompt and what `a.txt` held when it ran.
    struct Staller {
        timeouts: usize,
        edits: bool,
        gate: Option<Arc<tokio::sync::Notify>>,
        /// Told when a run that would time out falls silent instead (#4360).
        silent: Option<Arc<tokio::sync::Notify>>,
        /// Whether a run that would time out fails on its provider's sign-in instead (#4476).
        signed_out: bool,
        /// Whether its sessions answer a probe after a sleep.
        answers: bool,
        seen: std::sync::Mutex<Vec<(String, String)>>,
    }

    impl Staller {
        fn new(timeouts: usize, edits: bool, gate: Option<Arc<tokio::sync::Notify>>) -> Self {
            Self {
                timeouts,
                edits,
                gate,
                silent: None,
                signed_out: false,
                answers: true,
                seen: std::sync::Mutex::default(),
            }
        }
    }

    #[async_trait::async_trait]
    impl crate::llm::Executor for Staller {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute_with_activity(
            &self,
            task: &LlmTask,
            ctx: &TaskContext,
            activity: Option<&ActivityReporter>,
        ) -> Result<Ran> {
            let answers = self.answers;
            let _probed =
                activity.map(|activity| activity.probed_by(move || async move { answers }));
            self.execute(task, ctx).await
        }

        async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
            let file = ctx.workspace.join("a.txt");
            let held = std::fs::read_to_string(&file)?;
            let run = {
                let mut seen = self.seen.lock().unwrap();
                seen.push((task.prompt.clone(), held.clone()));
                seen.len()
            };
            if run <= self.timeouts {
                if self.edits {
                    std::fs::write(&file, format!("{held}run {run}\n"))?;
                    std::fs::write(ctx.workspace.join(format!("b{run}.txt")), "added\n")?;
                }
                if let Some(silent) = &self.silent {
                    silent.notify_one();
                    std::future::pending::<()>().await;
                }
                if self.signed_out {
                    anyhow::bail!(
                        "Copilot task failed: Authorization error. Your credentials may be \
                         expired or invalid. (Request ID: C0DE:1F2A:77AB)"
                    );
                }
                return Err(crate::llm::ModelTimeout("timed out after 3600s".to_owned()).into());
            }
            if let Some(gate) = &self.gate {
                gate.notified().await;
            }
            std::fs::write(&file, format!("{held}finished\n"))?;
            Ok(Ran::new("Reason: finished the fix", None))
        }
    }

    /// `text` with how long each timed-out run took ([`crate::pulls::duration_words`]) as
    /// `<time>`: tests don't depend on how fast a run that times out at once ends.
    fn timeless(text: &str) -> String {
        const AFTER: &str = "timed out after ";
        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find(AFTER) {
            out += &rest[..at + AFTER.len()];
            rest = &rest[at + AFTER.len()..];
            let digits = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            rest = &rest[digits..];
            for unit in [" seconds", " second", " minutes", " minute"] {
                if let Some(after) = rest.strip_prefix(unit) {
                    rest = after;
                    break;
                }
            }
            out += "<time>";
        }
        out + rest
    }

    /// A peer `w1` that follows pull request 7 with a [`Staller`] model, for a CI fix of
    /// `CI / build` whose check passes once `a.txt` says the fix finished.
    struct TimingOut {
        repo: tempfile::TempDir,
        _worktrees: tempfile::TempDir,
        root: PathBuf,
        head: String,
        agent: crate::agent::Agent,
        _events: tokio::sync::mpsc::UnboundedReceiver<crate::agent::Event>,
        model: Arc<Staller>,
        requester: EndpointId,
        asks: Arc<PullAsks>,
        opened: Opened,
        share: Share,
        signed: Evidence,
        failures: [(FailedCheck, CiLog); 1],
    }

    const TIMING_OUT_ROUND: &str = "CI fix 1 of 2";

    impl TimingOut {
        async fn new(model: Staller) -> Self {
            Self::with_settings(model, None, None).await
        }

        async fn with_settings(
            model: Staller,
            task_checks: Option<PathBuf>,
            profile: Option<crate::Profile>,
        ) -> Self {
            let repo = crate::worktree::tests::repo().await;
            let worktrees = tempfile::tempdir().unwrap();
            let root = worktrees.path().join("app");
            let head = std::process::Command::new("git")
                .arg("-C")
                .arg(repo.path())
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            let head = String::from_utf8(head.stdout).unwrap().trim().to_owned();
            let model = Arc::new(model);
            let mut config = crate::agent::tests::local_peer("w1");
            config.executor = Some(model.clone());
            config.task_checks = task_checks;
            config.pause_profile = profile;
            let (agent, events) = crate::agent::Agent::bind(config).await.unwrap();
            let requester = SecretKey::generate().public();
            let asks = Arc::new(PullAsks::default());
            let url = "https://github.com/acme/app/pull/7";
            let pull = crate::pulls::retry::PullRef {
                number: 7,
                url: url.to_owned(),
            };
            let notify = Arc::new(tokio::sync::Notify::new());
            agent
                .inner
                .served
                .lock()
                .unwrap()
                .pulls
                .insert((requester, 7), (pull, notify, Arc::clone(&asks)));
            let opened = Opened {
                number: 7,
                url: url.to_owned(),
                state: "OPEN".to_owned(),
                existed: true,
                proof: false,
                description_note: None,
            };
            let command = "git grep -q finished -- a.txt";
            let mut share = ci_share(&[]);
            share.path = repo.path().to_owned();
            share.checks = [("fixed".to_owned(), command.to_owned())].into();
            let key = SecretKey::generate().public();
            let mut signed = Evidence::new(EvidenceKind::Task, "w1", key, key, 1);
            signed.checks = vec![CheckResult {
                name: "fixed".into(),
                command: command.into(),
                exit_code: Some(0),
                passed: true,
                fails_without_change: false,
                timed_out_to_ci: false,
                toolchain: None,
                millis: 1,
                output: String::new(),
                cost: None,
            }];
            Self {
                repo,
                _worktrees: worktrees,
                root,
                head,
                agent,
                _events: events,
                model,
                requester,
                asks,
                opened,
                share,
                signed,
                failures: [(
                    FailedCheck::named("CI / build"),
                    CiLog::read("fake CI failure", "the failed job's log", 1),
                )],
            }
        }

        /// A try of the CI fix: its worktree, readied as the round readies it
        /// ([`Inner::carry_round`]), and what that applied.
        async fn worktree(&self) -> (Worktree, Option<Handed>) {
            let mut wt =
                Worktree::for_pull_request(self.repo.path(), &self.root, "p2p/boss/1", &self.head)
                    .await
                    .unwrap();
            let carried = self
                .agent
                .inner
                .carry_round(
                    &self.requester,
                    7,
                    &self.opened,
                    TIMING_OUT_ROUND,
                    &mut wt,
                    &self.head,
                    Some("CI / build"),
                    Vec::new(),
                    (&[], &[]),
                    &mut CommentUpdates::default(),
                )
                .await;
            (wt, carried)
        }

        async fn run(
            &self,
            wt: &Worktree,
            retry: &mut RetryRound,
            carried: Option<Handed>,
        ) -> Result<VerifiedPullTask> {
            self.run_within(wt, retry, carried, CHECK_TIMEOUT).await
        }

        /// [`Self::run`], whose checks time out after `check_timeout`.
        async fn run_within(
            &self,
            wt: &Worktree,
            retry: &mut RetryRound,
            carried: Option<Handed>,
            check_timeout: Duration,
        ) -> Result<VerifiedPullTask> {
            self.agent
                .inner
                .run_pull_task(
                    &self.requester,
                    7,
                    Access::Full,
                    &self.share,
                    wt,
                    PullTask::Ci(&self.failures, None, &self.head),
                    TIMING_OUT_ROUND,
                    &self.signed,
                    retry,
                    check_timeout,
                    carried,
                )
                .await
        }

        /// What the step's card says of the round now.
        fn card(&self) -> String {
            let progress = self.agent.inner.last_progress.lock().unwrap();
            progress
                .get(&(self.requester, 7))
                .map(|progress| progress.text.clone())
                .unwrap_or_default()
        }

        /// What the step's card says of the round's model's checks tool now (#2781).
        fn checks_tool(&self) -> Option<String> {
            let progress = self.agent.inner.last_progress.lock().unwrap();
            progress
                .get(&(self.requester, 7))
                .and_then(|progress| progress.checks_tool.as_deref().map(str::to_owned))
        }

        /// What the step's card says while the round waits for its next try, once the machine
        /// stopped its try with `error`.
        fn waiting_card(retry: &mut RetryRound, error: &anyhow::Error) -> String {
            assert!(
                retry.put_off(error, crate::pulls::maintenance::RETRY_DELAYS),
                "{error:#}"
            );
            let message = retry.scheduled().message();
            let (_, why) = message
                .split_once(" UTC: ")
                .unwrap_or_else(|| panic!("{message}"));
            timeless(why)
        }

        /// What `tree` holds in `path`.
        fn file_in(&self, tree: &str, path: &str) -> String {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(self.repo.path())
                .args(["show", &format!("{tree}:{path}")])
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap()
        }
    }

    async fn rust_fix(allowed: bool, install_ok: bool) -> (Vec<String>, String) {
        let gate = Arc::new(tokio::sync::Notify::new());
        let home = tempfile::tempdir().unwrap();
        let profile = crate::Profile::open_in(home.path(), "w1").unwrap();
        std::fs::create_dir_all(&profile.dir).unwrap();
        let mut fx = TimingOut::with_settings(
            Staller::new(0, true, Some(gate.clone())),
            None,
            Some(profile.clone()),
        )
        .await;
        if allowed {
            profile.set_install_ci_rust(true).unwrap();
        }
        // The fixture's text-only checkout has no real Rust tools to probe. Use this
        // worker's signed measurement and the failed job's own log.
        let command = "cargo clippy --all-targets --locked -- -D warnings";
        fx.share.checks = [("clippy".to_owned(), command.to_owned())].into();
        fx.signed.signer_id = fx.agent.id().to_string();
        let mut check = passed_check("clippy", command);
        check.toolchain = Some(crate::toolchain::Versions::parse(
            "rustc 1.100.1 (abc)",
            "clippy 0.1.100 (abc)",
        ));
        fx.signed.checks = vec![check];
        fx.failures = [(
            FailedCheck::named("CI / fmt-clippy"),
            CiLog::read(
                "stable-x86_64-unknown-linux-gnu updated - rustc 1.101.0 \
                 (from rustc 1.100.1) SETUP_SENTINEL\n\
                 toolchain: invalid;SETUP_SENTINEL\n\
                 rustc SETUP_SENTINEL\n\
                 error: new lint",
                "the failed job's log",
                1,
            ),
        )];
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = calls.clone();
        let fake = move |name: &str, command: &str, options: &crate::evidence::CheckOptions| {
            let mut result = passed_check(name, command);
            if let Some(program) = &options.program {
                assert_eq!(program.join(" "), command);
                if !install_ok {
                    result.exit_code = Some(1);
                    result.passed = false;
                }
            }
            log.lock().unwrap().push(command.to_owned());
            result
        };
        let (wt, carried) = fx.worktree().await;
        let mut retry = RetryRound::default();
        let running =
            crate::evidence::FAKE_CHECK.scope(Box::new(fake), fx.run(&wt, &mut retry, carried));
        let watching = async {
            while fx.model.seen.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let card = fx.card();
            gate.notify_one();
            card
        };
        let (fixed, card) = tokio::time::timeout(Duration::from_secs(60), async {
            tokio::join!(running, watching)
        })
        .await
        .unwrap();
        let details = fixed.unwrap().details;
        let (merge_share, merge_work) = retry
            .rust
            .for_merge(&fx.share, &fx.signed, || {
                fx.agent.inner.controls.ci_rust_allowed()
            })
            .unwrap();
        let (run, _) = update_round_checks(&merge_work, &merge_share, Access::Full, false);
        if allowed && install_ok {
            assert_eq!(run, ["clippy"]);
            assert!(merge_share.checks["clippy"].starts_with("cargo +1.101.0 clippy "));
            profile.set_install_ci_rust(false).unwrap();
            let (_, revoked) = retry
                .rust
                .for_merge(&fx.share, &fx.signed, || {
                    fx.agent.inner.controls.ci_rust_allowed()
                })
                .unwrap();
            assert!(revoked.checks.is_empty());
        } else {
            assert!(run.is_empty(), "{run:?}");
        }
        let mut rounds = reviews::MaintenanceRounds::default();
        retry.needs_person = true;
        rounds.ci_retries.insert(fx.head.clone(), retry);
        let wait = fx.agent.inner.ci_person_wait(
            &rounds,
            &fx.head,
            &["CI / fmt-clippy".to_owned()],
            &fx.share,
            &fx.signed,
            false,
        );
        let prompt = fx.model.seen.lock().unwrap()[0].0.clone();
        assert!(prompt.contains("error: new lint"), "{prompt}");
        for text in [&card, &prompt, &wait, &details] {
            assert!(!text.contains("SETUP_SENTINEL"), "{text}");
            let why =
                "CI ran rustc 1.101.0, this worker 1.100.1: clippy here can't see CI's new lints";
            assert!(text.contains(why), "{text}");
            if !allowed || !install_ok {
                assert!(text.contains("left to CI: `clippy`"), "{text}");
                assert!(!text.contains("Checks passed: `clippy`"), "{text}");
            }
        }
        fx.agent.shutdown().await;
        (calls.lock().unwrap().clone(), details)
    }

    #[tokio::test]
    async fn a_ci_fix_never_substitutes_the_default_rustc_for_an_unmeasured_override() {
        let dir = tempfile::tempdir().unwrap();
        let failures = [(
            FailedCheck::named("CI / fmt-clippy"),
            CiLog::read("rustc 1.101.0", "job", 1),
        )];
        let name = "clippy".to_owned();
        // No Rust checkout or tools: the override can't be measured, even though
        // the worker's default happens to match CI.
        for command in [
            "cargo +other clippy",
            "env RUSTUP_TOOLCHAIN=other cargo clippy",
            "cargo fmt --check && cargo +other clippy",
            "cd sub && cargo clippy",
        ] {
            let (rust, commands) = RustChecks::prepare(
                &failures,
                &[(&name, Some(&command.to_owned()))],
                dir.path(),
                Some("1.101.0"),
                || false,
                CHECK_TIMEOUT,
                |_, _| false,
            )
            .await;
            assert_eq!(rust.left, ["clippy"], "{command}");
            assert!(rust.note.contains("couldn't verify"), "{}", rust.note);
            assert!(commands.is_empty());
        }
    }

    /// No check is called `clippy`, and the step's signed work didn't run the one that is it.
    #[tokio::test]
    async fn an_opted_in_ci_fix_finds_the_folders_clippy_by_command_and_installs_what_it_runs() {
        let home = tempfile::tempdir().unwrap();
        let profile = crate::Profile::open_in(home.path(), "w1").unwrap();
        std::fs::create_dir_all(&profile.dir).unwrap();
        profile.set_install_ci_rust(true).unwrap();
        let model = Staller::new(0, true, None);
        let mut fx = TimingOut::with_settings(model, None, Some(profile)).await;
        let lint = "cargo fmt --check && cargo clippy --locked";
        fx.share.checks.insert("lint".to_owned(), lint.to_owned());
        fx.signed.signer_id = fx.agent.id().to_string();
        fx.signed.checks[0].toolchain = Some(crate::toolchain::Versions::parse(
            "rustc 1.100.1 (abc)",
            "clippy 0.1.100 (abc)",
        ));
        fx.failures = [(
            FailedCheck::named("CI / fmt-clippy"),
            CiLog::read("rustc 1.101.0\nerror: new lint", "the failed job's log", 1),
        )];
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = calls.clone();
        let fake = move |name: &str, command: &str, _: &crate::evidence::CheckOptions| {
            log.lock().unwrap().push(command.to_owned());
            passed_check(name, command)
        };
        let (wt, carried) = fx.worktree().await;
        let mut retry = RetryRound::default();
        crate::evidence::FAKE_CHECK
            .scope(Box::new(fake), fx.run(&wt, &mut retry, carried))
            .await
            .unwrap();
        let rust: Vec<_> = calls
            .lock()
            .unwrap()
            .iter()
            .filter(|command| !command.starts_with("git "))
            .cloned()
            .collect();
        assert_eq!(
            rust,
            [
                "rustup toolchain install 1.101.0 --component clippy --component rustfmt",
                "cargo +1.101.0 fmt --check && cargo +1.101.0 clippy --locked",
            ]
        );
        fx.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_ci_fix_does_not_pick_one_of_two_clippy_releases_or_change_unrelated_checks() {
        let share = ci_share(&[]);
        let checks: Vec<_> = share.checks.iter().map(|(n, c)| (n, Some(c))).collect();
        let failures = [
            ("linux / clippy", "rustc 1.101.0"),
            ("windows / clippy", "rustc 1.100.1"),
            ("CI / test", "rustc 1.100.1"),
        ]
        .map(|(name, log)| (FailedCheck::named(name), CiLog::read(log, "job", 1)));
        let unexpected = Box::new(
            |_: &str, command: &str, _: &crate::evidence::CheckOptions| -> CheckResult {
                panic!("unexpected command: {command}")
            },
        );
        let (rust, commands) = crate::evidence::FAKE_CHECK
            .scope(
                unexpected,
                RustChecks::prepare(
                    &failures,
                    &checks,
                    &share.path,
                    Some("1.100.1"),
                    || true,
                    CHECK_TIMEOUT,
                    |_, _| false,
                ),
            )
            .await;
        assert_eq!(rust.left, ["clippy"]);
        assert!(rust.note.contains("several Rust releases"), "{}", rust.note);
        assert!(commands.is_empty(), "{commands:?}");
    }

    #[tokio::test]
    async fn a_ci_fix_explains_the_rust_difference_and_leaves_clippy_to_ci_by_default() {
        let (calls, details) = rust_fix(false, true).await;
        assert!(calls.is_empty(), "{calls:?}");
        assert!(details.contains("CI verifies the fix"), "{details}");
    }

    #[tokio::test]
    async fn an_opted_in_ci_fix_installs_the_job_release_then_runs_the_folders_clippy_with_it() {
        let (calls, details) = rust_fix(true, true).await;
        assert_eq!(
            calls,
            [
                "rustup toolchain install 1.101.0 --component clippy",
                "cargo +1.101.0 clippy --all-targets --locked -- -D warnings"
            ]
        );
        assert!(details.contains("Checks passed: `clippy`"), "{details}");
    }

    #[tokio::test]
    async fn a_failed_ci_rust_install_never_falls_back_to_the_workers_clippy() {
        let (calls, details) = rust_fix(true, false).await;
        assert_eq!(
            calls,
            ["rustup toolchain install 1.101.0 --component clippy"]
        );
        assert!(
            details.contains("couldn't install rustc 1.101.0"),
            "{details}"
        );
    }

    /// Issue #1677: a CI fix whose model's first run times out doesn't stop for the machine:
    /// its second run goes on in the same worktree from the first run's edits, told what
    /// changed, and the step's card says how far the first run got. Once its checks pass, the
    /// work it commits holds both runs' edits.
    #[tokio::test]
    async fn a_round_whose_model_times_out_goes_on_in_its_next_run_from_its_edits() {
        let gate = Arc::new(tokio::sync::Notify::new());
        let fx = TimingOut::new(Staller::new(1, true, Some(Arc::clone(&gate)))).await;
        let (wt, carried) = fx.worktree().await;
        assert!(carried.is_none());
        let mut retry = RetryRound::default();
        let running = fx.run(&wt, &mut retry, carried);
        // The card while the second run works.
        let watching = async {
            loop {
                let card = fx.card();
                if card.contains("attempt 2 of 2") {
                    gate.notify_one();
                    return card;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let (fixed, card) = tokio::join!(running, watching);
        let fixed = fixed.unwrap();
        assert_eq!(
            timeless(&card),
            "CI fix 1 of 2 · attempt 2 of 2: the model is fixing failed check `CI / build`, \
             going on from its last run's 2 changed files (it timed out after <time>)"
        );
        let seen = fx.model.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert_eq!(seen[1].1, "one\nrun 1\n", "the first run's edits were kept");
        let prompt = timeless(&seen[1].0);
        assert!(
            prompt.contains("the model timed out after <time>")
                && prompt.contains("Files changed in the worktree so far:")
                && prompt.contains("b1.txt"),
            "{prompt}"
        );
        assert_eq!(retry.failures, [MODEL_UNFINISHED]);
        assert_eq!(fixed.ci_reason.as_deref(), Some("finished the fix"));
        assert_eq!(
            fx.file_in(&fixed.tree, "a.txt"),
            "one\nrun 1\nfinished\n",
            "its commit holds both runs' edits"
        );
        assert_eq!(fx.file_in(&fixed.tree, "b1.txt"), "added\n");
        drop(wt);
        fx.agent.shutdown().await;
    }

    /// #4360: a round's run whose model falls silent ends after 25 minutes, and its next run
    /// goes on from its edits, with the reason on the card. On the last run, the round stops
    /// for the machine, as when its model times out, and its next try applies those edits.
    #[tokio::test]
    async fn a_round_whose_model_falls_silent_goes_on_in_its_next_run_and_says_why() {
        const WHY: &str = "no activity for 25 min: the model session stopped answering";
        for silent_runs in [1, 2] {
            let gate = Arc::new(tokio::sync::Notify::new());
            let silent = Arc::new(tokio::sync::Notify::new());
            let mut model = Staller::new(silent_runs, true, Some(Arc::clone(&gate)));
            model.silent = Some(Arc::clone(&silent));
            let fx = TimingOut::new(model).await;
            let (wt, carried) = fx.worktree().await;
            let mut retry = RetryRound::default();
            let running = fx.run(&wt, &mut retry, carried);
            let watching = async {
                for _ in 0..silent_runs {
                    silent.notified().await;
                    crate::llm::tests::pass_the_silence_limit().await;
                }
                while !fx.card().contains("attempt 2 of 2") {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                gate.notify_one();
                fx.card()
            };
            let (ran, card) = tokio::join!(running, watching);
            assert_eq!(
                card,
                format!("CI fix 1 of 2 · {WHY}; attempt 2 of 2 starts")
            );
            let seen = fx.model.seen.lock().unwrap().clone();
            assert_eq!(seen.len(), 2, "{seen:?}");
            assert_eq!(seen[1].1, "one\nrun 1\n", "the first run's edits were kept");
            assert!(seen[1].0.contains(WHY), "{}", seen[1].0);
            match ran {
                Ok(fixed) => {
                    assert_eq!(silent_runs, 1);
                    let fixed = fx.file_in(&fixed.tree, "a.txt");
                    assert_eq!(fixed, "one\nrun 1\nfinished\n");
                    drop(wt);
                }
                Err(error) => {
                    assert_eq!(silent_runs, 2, "{error:#}");
                    assert!(error.is::<MachineStop>(), "{error:#}");
                    // The worktree goes as the try ends, handing on what it left.
                    drop(wt);
                    assert_eq!(
                        TimingOut::waiting_card(&mut retry, &error),
                        "the last try stopped for the machine: the model session stopped \
                         answering; the next try goes on from its 3 changed files"
                    );
                    let (wt, carried) = fx.worktree().await;
                    let carried = carried.expect("the next try goes on with those edits");
                    let fixed = fx.run(&wt, &mut retry, Some(carried)).await.unwrap();
                    let fixed = fx.file_in(&fixed.tree, "a.txt");
                    assert_eq!(fixed, "one\nrun 1\nrun 2\nfinished\n");
                    drop(wt);
                }
            }
            fx.agent.shutdown().await;
        }
    }

    /// #4360: a round whose model's session doesn't answer after the machine slept starts its
    /// attempt over on the work it left, without using a try.
    #[tokio::test]
    async fn a_round_whose_session_froze_in_a_sleep_starts_its_attempt_over_without_a_try() {
        let gate = Arc::new(tokio::sync::Notify::new());
        let silent = Arc::new(tokio::sync::Notify::new());
        let mut model = Staller::new(1, true, Some(Arc::clone(&gate)));
        model.silent = Some(Arc::clone(&silent));
        model.answers = false;
        let fx = TimingOut::new(model).await;
        let (wt, carried) = fx.worktree().await;
        let mut retry = RetryRound::default();
        let running = fx.run(&wt, &mut retry, carried);
        let watching = async {
            silent.notified().await;
            crate::llm::tests::sleep_through(Duration::from_secs(7 * 60 * 60)).await;
            while !fx.card().contains("new session") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            gate.notify_one();
            fx.card()
        };
        let (ran, card) = tokio::join!(running, watching);
        assert_eq!(
            card,
            "CI fix 1 of 2 · the machine slept and the model session didn't answer; attempt 1 of \
             2 goes on in a new session"
        );
        let fixed = fx.file_in(&ran.unwrap().tree, "a.txt");
        assert_eq!(fixed, "one\nrun 1\nfinished\n");
        assert_eq!(fx.model.seen.lock().unwrap().len(), 2);
        drop(wt);
        fx.agent.shutdown().await;
    }

    /// Issue #1677: a CI fix whose model times out on its last attempt stops for the machine,
    /// and hands what it changed and hadn't committed to the round's next try, as a moved
    /// round does (#1600): the step's card says how far it got. The next try applies those
    /// edits before its model runs, tells its model so, and commits the work once its checks
    /// pass.
    #[tokio::test]
    async fn a_round_that_times_out_on_its_last_attempt_hands_its_edits_to_its_next_try() {
        let fx = TimingOut::new(Staller::new(2, true, None)).await;
        let (wt, carried) = fx.worktree().await;
        let mut retry = RetryRound::default();
        let Err(error) = fx.run(&wt, &mut retry, carried).await else {
            panic!("the try stopped as its model timed out");
        };
        assert!(error.is::<MachineStop>(), "{error:#}");
        // The worktree goes as the try ends, handing on what it left.
        drop(wt);
        assert_eq!(
            TimingOut::waiting_card(&mut retry, &error),
            "the last try stopped for the machine: the model timed out after <time>; the next \
             try goes on from its 3 changed files"
        );

        let (wt, carried) = fx.worktree().await;
        let carried = carried.expect("the next try goes on with the last try's edits");
        assert!(carried.answer.is_none());
        assert_eq!(
            timeless(&fx.card()),
            "pull request #7: CI fix 1 of 2: applied what its last try changed and hadn't \
             committed when the model timed out after <time>; its model goes on from them \
             (https://github.com/acme/app/pull/7)"
        );
        let fixed = fx.run(&wt, &mut retry, Some(carried)).await.unwrap();
        let seen = fx.model.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert_eq!(
            seen[2].1, "one\nrun 1\nrun 2\n",
            "applied before the model ran"
        );
        let prompt = timeless(&seen[2].0);
        assert!(
            prompt.contains(
                "this round's last try stopped because the model timed out after <time>; what \
                 its model had changed is applied in your folder"
            ) && prompt.contains("b2.txt"),
            "{prompt}"
        );
        assert!(
            timeless(&fixed.details)
                .contains("It went on with the work its last try kept when the model timed out"),
            "{}",
            fixed.details
        );
        assert_eq!(
            fx.file_in(&fixed.tree, "a.txt"),
            "one\nrun 1\nrun 2\nfinished\n"
        );
        assert_eq!(fx.file_in(&fixed.tree, "b2.txt"), "added\n");
        drop(wt);
        fx.agent.shutdown().await;
    }

    /// Step 7 as `fx`'s agent serves it, with `left` of its `timeout=`.
    fn serve_step(fx: &TimingOut, left: Duration) {
        let key = (fx.requester, 7);
        let step = crate::agent::ServedTask {
            cancel: None,
            plan_step: true,
            repair: false,
            label: None,
            awaiting_replay: None,
            named: None,
            branch: None,
            sessions: Default::default(),
            work: Default::default(),
            checks_tool: None,
            opening_warning: None,
            conflicts: None,
            patch_refused: None,
            withdrawn: false,
            log: None,
            reporter: Default::default(),
            time_left: None,
        };
        let inner = &fx.agent.inner;
        inner.served.lock().unwrap().running.insert(key, step);
        inner.hear_time_left(key, left.as_secs(), 0);
    }

    /// Issue #4664: a round near its step's `timeout=` isn't ended while its checks run, as that
    /// time doesn't count toward the timeout, unless it merges: then it counts as merging.
    #[tokio::test]
    async fn a_round_near_its_timeout_is_not_ended_while_its_checks_run() {
        const LEFT: Duration = Duration::from_secs(2);
        let fx = TimingOut::new(Staller::new(0, true, None)).await;
        let inner = &fx.agent.inner;
        let report = |phase| {
            let progress = Progress::new(phase, "running check test");
            inner.send_progress(&fx.requester, 7, progress);
        };
        let soon = Duration::from_secs(20);

        report(Phase::Checking);
        serve_step(&fx, LEFT);
        let mut ending = Box::pin(inner.near_timeout(&fx.requester, 7));
        let checked = tokio::time::timeout(LEFT * 3 / 2, &mut ending).await;
        assert!(checked.is_err(), "its checks were cut short: {checked:?}");
        report(Phase::Running);
        let worked = tokio::time::timeout(soon, ending).await;
        assert!(worked.is_ok(), "its model's time counts again");

        fx.asks.merging.store(true, Ordering::SeqCst);
        report(Phase::Checking);
        serve_step(&fx, LEFT);
        let merged = tokio::time::timeout(soon, inner.near_timeout(&fx.requester, 7)).await;
        assert!(merged.is_ok(), "the time it merges counts");
        inner.served.lock().unwrap().running.clear();
        fx.agent.shutdown().await;
    }

    /// Issue #4664: a model session that doesn't stop never holds up a round that its step's
    /// `timeout=` is about to end: the round says what it kept within the time left. Its edits
    /// stay here even if its step ends while it still waits for the session.
    #[tokio::test]
    async fn a_session_that_does_not_stop_never_costs_a_round_near_its_timeout_its_edits() {
        const LEFT: Duration = Duration::from_secs(8);
        for cancelled in [false, true] {
            let fx = TimingOut::new(Staller::new(0, true, None)).await;
            let (wt, _) = fx.worktree().await;
            std::fs::write(wt.path.join("a.txt"), "one\nrun 1\n").unwrap();
            let inner = &fx.agent.inner;
            let reporter = ActivityReporter::default();
            reporter.stopping(tokio::spawn(std::future::pending()));
            serve_step(&fx, LEFT);
            let stopping = inner.stopped_at_limit(
                (&fx.requester, 7, TIMING_OUT_ROUND),
                &wt,
                PullTask::Ci(&fx.failures, None, &fx.head),
                Some(&fx.asks),
                Some(&reporter),
                (NEAR_TIMEOUT, Duration::from_secs(60)),
            );
            let within = if cancelled {
                Duration::from_millis(50)
            } else {
                LEFT
            };
            let ended = tokio::time::timeout(within, stopping).await;
            assert_eq!(ended.is_err(), cancelled, "{ended:?}");
            if let Ok(error) = ended {
                let text = format!("{error:#}");
                assert!(text.contains("the next try goes on from"), "{text}");
                assert!(fx.card().contains(&text), "{}", fx.card());
            }
            drop(wt);
            inner.keep_round_left(&fx.requester, 7, None);
            let left = inner
                .round_left(&fx.requester, &fx.opened.url)
                .expect("it stays here");
            assert!(left.patch.contains("+run 1"), "{}", left.patch);
            inner.served.lock().unwrap().running.clear();
            fx.agent.shutdown().await;
        }
    }

    /// Issue #4476: a CI fix whose model provider's sign-in failed stops at once, with its
    /// attempts left. What it changed goes with its step as that moves, with the owner's request
    /// it was for, and stays here too: the step finds it if it comes back without it. Changes
    /// too large to hand on stay here only, and the step's card says so.
    #[tokio::test]
    async fn a_round_a_failed_sign_in_stopped_hands_on_its_edits_or_keeps_them_here() {
        const URL: &str = "https://github.com/acme/app/pull/7";
        for large in [false, true] {
            let mut model = Staller::new(1, true, None);
            model.signed_out = true;
            let fx = TimingOut::new(model).await;
            let (wt, carried) = fx.worktree().await;
            let mut retry = RetryRound::default();
            let Err(error) = fx.run(&wt, &mut retry, carried).await else {
                panic!("the try stopped as its sign-in failed");
            };
            assert!(error.is::<SignInStop>(), "{error:#}");
            assert_eq!(fx.model.seen.lock().unwrap().len(), 1, "no second attempt");
            if large {
                let line = "a line of a large file\n";
                let lines = crate::worktree::MAX_PATCH_BYTES / line.len() + 1;
                std::fs::write(wt.path.join("large.txt"), line.repeat(lines)).unwrap();
            }
            drop(wt);

            assert!(retry.put_off(&error, crate::pulls::maintenance::RETRY_DELAYS));
            let note = fx.asks.waits_for_sign_in(retry.scheduled().sign_in());
            let told = fx.asks.sign_in.lock().unwrap().clone().unwrap();
            assert_eq!((told.failed, told.files), (true, Some(2)));
            assert_eq!(told.too_large, large);
            assert_eq!(
                note.is_some_and(|note| note.contains("too large to hand on")),
                large
            );

            *fx.asks.head.lock().unwrap() = Some(fx.head.as_str().into());
            let request = crate::pulls::RoundRequest::RetryCi;
            fx.asks.request_waits(request);
            let moved = fx.asks.moved_round().expect("the request goes along");
            assert_eq!(moved.pending, Some(request));
            assert_eq!(moved.patch.contains("+run 1"), !large);
            let inner = &fx.agent.inner;
            inner.keep_round_left(&fx.requester, 7, Some(&moved));
            let left = inner.round_left(&fx.requester, URL).expect("it stays here");
            assert_eq!((left.pending, &left.head), (None, &fx.head));
            assert!(left.patch.contains("+run 1"));
            assert_eq!(left.patch.contains("large.txt"), large);
            assert!(inner.round_left(&fx.requester, URL).is_none(), "taken once");
            fx.agent.shutdown().await;
        }
    }

    /// Issue #4476: when the files a round a failed sign-in stopped had changed couldn't be
    /// counted as it stopped, but were kept as its worktree went, its requester still hears how
    /// many they are, and whether they are too large to hand on.
    #[tokio::test]
    async fn edits_that_could_not_be_counted_still_keep_a_round_here_when_too_large() {
        for large in [false, true] {
            let mut model = Staller::new(1, true, None);
            model.signed_out = true;
            let fx = TimingOut::new(model).await;
            let (wt, carried) = fx.worktree().await;
            // Counting copies the worktree's index here; handing on doesn't.
            let copy = wt.path.with_extension("index-copy");
            std::fs::create_dir(&copy).unwrap();
            let mut retry = RetryRound::default();
            let Err(error) = fx.run(&wt, &mut retry, carried).await else {
                panic!("the try stopped as its sign-in failed");
            };
            let stop = error.downcast_ref::<SignInStop>();
            assert_eq!(stop.expect("a failed sign-in").files, None);
            if large {
                let line = "a line of a large file\n";
                let lines = crate::worktree::MAX_PATCH_BYTES / line.len() + 1;
                std::fs::write(wt.path.join("large.txt"), line.repeat(lines)).unwrap();
            }
            drop(wt);
            std::fs::remove_dir(&copy).unwrap();

            assert!(retry.put_off(&error, crate::pulls::maintenance::RETRY_DELAYS));
            let note = fx.asks.waits_for_sign_in(retry.scheduled().sign_in());
            let told = fx.asks.sign_in.lock().unwrap().clone().unwrap();
            assert_eq!(told.too_large, large);
            assert_eq!(told.files, Some(if large { 3 } else { 2 }));
            assert_eq!(
                note.is_some_and(|note| note.contains("too large to hand on")),
                large
            );
            fx.agent.shutdown().await;
        }
    }

    /// Issue #4476: work too large to hand on, of a round a failed sign-in stopped, is still here
    /// for its step once an upgrade restarted the agent, for a day.
    #[tokio::test]
    async fn work_too_large_to_hand_on_outlives_its_agents_restart() {
        const URL: &str = "https://github.com/acme/app/pull/7";
        let home = tempfile::tempdir().unwrap();
        let profile = crate::Profile::open_in(home.path(), "w1").unwrap();
        let start = || async {
            let mut config = crate::agent::tests::local_peer("w1");
            config.upgrade_profile = Some(profile.clone());
            crate::agent::Agent::bind(config).await.unwrap().0
        };
        let requester = SecretKey::generate().public();
        let round = crate::pulls::MovedRound {
            head: "a".repeat(40),
            patch: "+a line\n".repeat(crate::worktree::MAX_PATCH_BYTES / 8 + 1),
            ..Default::default()
        };
        let leave = |agent: &crate::agent::Agent| {
            let asks = PullAsks::default();
            *asks.handed.lock().unwrap() = Some(("w1".to_owned(), round.clone()));
            let pull = crate::pulls::retry::PullRef {
                number: 7,
                url: URL.to_owned(),
            };
            let step = (pull, Arc::default(), Arc::new(asks));
            let inner = &agent.inner;
            inner
                .served
                .lock()
                .unwrap()
                .pulls
                .insert((requester, 7), step);
            assert!(
                inner
                    .pull_asks(&requester, 7)
                    .unwrap()
                    .moved_round()
                    .is_none()
            );
            inner.keep_round_left(&requester, 7, None);
        };

        let before = start().await;
        leave(&before);
        before.shutdown().await;
        let after = start().await;
        let other = SecretKey::generate().public();
        assert!(after.inner.round_left(&other, URL).is_none());
        let left = after.inner.round_left(&requester, URL);
        assert!(left.is_some_and(|left| left == round));
        assert!(
            after.inner.round_left(&requester, URL).is_none(),
            "taken once"
        );

        leave(&after);
        after.shutdown().await;
        for file in std::fs::read_dir(profile.dir.join("rounds-left")).unwrap() {
            let path = file.unwrap().path();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            let day = Duration::from_secs(24 * 3600);
            file.set_modified(std::time::SystemTime::now() - day)
                .unwrap();
        }
        let later = start().await;
        assert!(later.inner.round_left(&requester, URL).is_none());
        later.shutdown().await;
    }

    /// Issue #4476: when git can't read what a round a failed sign-in stopped had changed, its
    /// worktree stays with that, the round stays here and says so, and its next try waits rather
    /// than start over. Once git can read it, that try goes on with the changes and the worktree
    /// goes.
    #[tokio::test]
    async fn a_round_whose_changes_cannot_be_read_keeps_its_worktree_until_they_can() {
        let mut model = Staller::new(1, true, None);
        model.signed_out = true;
        let fx = TimingOut::new(model).await;
        let (wt, carried) = fx.worktree().await;
        let mut retry = RetryRound::default();
        let Err(error) = fx.run(&wt, &mut retry, carried).await else {
            panic!("the try stopped as its sign-in failed");
        };
        let kept = wt.path.clone();
        let link = std::fs::read_to_string(kept.join(".git")).unwrap();
        let lock = Path::new(link.trim().strip_prefix("gitdir: ").unwrap()).join("index.lock");
        std::fs::write(&lock, "").unwrap();
        drop(wt);
        assert!(kept.join("b1.txt").exists(), "its changes stay on disk");

        assert!(retry.put_off(&error, crate::pulls::maintenance::RETRY_DELAYS));
        let note = fx.asks.waits_for_sign_in(retry.scheduled().sign_in());
        assert!(note.is_some_and(|note| note.contains("couldn't be read")));
        let told = fx.asks.sign_in.lock().unwrap().clone().unwrap();
        assert_eq!((told.unread, told.files), (true, Some(2)));
        let ready = || {
            let inner = &fx.agent.inner;
            inner.kept_can_be_read(&fx.requester, 7, &fx.head, Some("CI / build"))
        };
        let waits = ready().unwrap_err();
        assert!(waits.to_string().contains(&kept.display().to_string()));
        assert!(kept.exists());
        // However long that lasts, it uses no try and its requester still hears why it is here.
        for _ in 0..5 {
            assert!(retry.put_off(&waits, crate::pulls::maintenance::RETRY_DELAYS));
            assert!(!retry.done && !retry.stops_exhausted() && retry.already_tried());
            let wait = retry.scheduled();
            assert!(wait.message().contains("without using a try"));
            fx.asks.waits_for_sign_in(wait.sign_in());
            assert_eq!(fx.asks.sign_in.lock().unwrap().as_ref(), Some(&told));
        }
        // Its requester says the sign-in works at each of its looks: that wakes the step once.
        fx.asks.sign_in_works(told.at);
        assert_eq!(fx.asks.take_signed_in().as_ref(), Some(&told));
        fx.asks.sign_in_works(told.at);
        assert!(fx.asks.take_signed_in().is_none());

        std::fs::remove_file(&lock).unwrap();
        ready().unwrap();
        assert!(!kept.exists(), "nothing is left in it");
        let (wt, carried) = fx.worktree().await;
        assert!(carried.is_some());
        let text = std::fs::read_to_string(wt.path.join("a.txt")).unwrap();
        assert_eq!(text.replace("\r\n", "\n"), "one\nrun 1\n");
        drop(wt);
        fx.agent.shutdown().await;
    }

    /// Issue #1677: a CI fix whose model times out on both attempts without changing anything
    /// (the CI log saved for it doesn't count) stops for the machine as before, and its card
    /// says so: its next try starts over from the pull request's head, with nothing applied.
    #[tokio::test]
    async fn a_timed_out_round_with_no_edits_retries_from_the_start() {
        let fx = TimingOut::new(Staller::new(2, false, None)).await;
        let (wt, _) = fx.worktree().await;
        let mut retry = RetryRound::default();
        let Err(error) = fx.run(&wt, &mut retry, None).await else {
            panic!("the try stopped as its model timed out");
        };
        assert!(error.is::<MachineStop>(), "{error:#}");
        assert_eq!(
            timeless(&fx.card()),
            "CI fix 1 of 2 · attempt 2 of 2: the model is fixing failed check `CI / build`, \
             after its last run timed out after <time>, having changed nothing"
        );
        drop(wt);
        assert!(fx.asks.moved_round().is_none(), "nothing was kept");
        assert_eq!(
            TimingOut::waiting_card(&mut retry, &error),
            "the last try stopped for the machine: the model timed out after <time>, having \
             changed nothing; the next try starts over"
        );

        let (wt, carried) = fx.worktree().await;
        assert!(carried.is_none(), "nothing was kept");
        fx.run(&wt, &mut retry, None).await.unwrap();
        let seen = fx.model.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert_eq!(seen[2].1, "one\n", "the next try started from the head");
        drop(wt);
        fx.agent.shutdown().await;
    }

    /// Issue #3365: a CI fix whose check times out while the worker is loaded (both its task
    /// slots in use) doesn't spend a try on it: it keeps what its model changed and its answer,
    /// and waits for the machine, as the step's card says, and the round still has all three
    /// tries after the wait. Its next try, once the machine has room, checks the same work
    /// again without running the model, and passes. The same timeout on an idle worker counts
    /// as one of the three tries, as before, and keeps nothing.
    #[tokio::test]
    async fn a_check_that_times_out_on_a_loaded_worker_waits_for_the_machine_without_a_try() {
        const TIMEOUT: Duration = Duration::from_secs(5);
        const DELAYS: [Duration; 2] = crate::pulls::maintenance::RETRY_DELAYS;
        let mut fx = TimingOut::new(Staller::new(0, false, None)).await;
        let flags = tempfile::tempdir().unwrap();
        let flag = flags.path().join("slow");
        std::fs::write(&flag, "").unwrap();
        // Slow while the flag is there.
        let slow = format!(
            r#"node -e "require('fs').existsSync('{}') && setTimeout(() => {{}}, 60000)""#,
            flag.display().to_string().replace('\\', "/")
        );
        fx.share.checks = [("fixed".to_owned(), slow.clone())].into();
        fx.signed.checks[0].command = slow;
        let inner = &fx.agent.inner;
        let _own = inner.take_slot(&fx.requester, 7, None).await;
        let other = inner
            .take_slot(&SecretKey::generate().public(), 99, None)
            .await;
        let plain = || -> anyhow::Error { MachineStop("the model timed out".to_owned()).into() };

        let (wt, carried) = fx.worktree().await;
        let mut retry = RetryRound::default();
        let Err(error) = fx.run_within(&wt, &mut retry, carried, TIMEOUT).await else {
            panic!("the check timed out");
        };
        let said = "check fixed timed out after 5s while the machine was loaded (all 2 of its \
                    task slots were in use); the next try checks the same work again, without \
                    running the model";
        assert_eq!(
            error
                .downcast_ref::<MachineStop>()
                .map(|stop| stop.0.as_str()),
            Some(said),
            "{error:#}"
        );
        drop(wt);
        assert!(retry.put_off(&error, DELAYS));
        let card = retry.scheduled().message();
        assert!(
            card.starts_with("waiting for the machine: trying again at ")
                && card.ends_with(&format!(" UTC, without using a try: {said}")),
            "{card}"
        );

        drop(other);
        std::fs::remove_file(&flag).unwrap();
        let (wt, carried) = fx.worktree().await;
        let carried = carried.expect("the next try goes on with the work its last try kept");
        assert!(carried.answer.is_some(), "and its model's answer");
        let fixed = fx
            .run_within(&wt, &mut retry, Some(carried), TIMEOUT)
            .await
            .unwrap();
        assert_eq!(fx.model.seen.lock().unwrap().len(), 1, "the model ran once");
        assert_eq!(fx.file_in(&fixed.tree, "a.txt"), "one\nfinished\n");
        drop(wt);
        // The wait used none of the round's three tries.
        assert!(retry.put_off(&plain(), DELAYS));
        assert!(retry.put_off(&plain(), DELAYS));
        assert!(!retry.put_off(&plain(), DELAYS) && retry.stops_exhausted());

        // On an idle worker, the same timeout counts as a try, as before.
        std::fs::write(&flag, "").unwrap();
        let (wt, carried) = fx.worktree().await;
        let mut retry = RetryRound::default();
        let Err(error) = fx.run_within(&wt, &mut retry, carried, TIMEOUT).await else {
            panic!("the check timed out");
        };
        assert_eq!(
            error
                .downcast_ref::<MachineStop>()
                .map(|stop| stop.0.as_str()),
            Some("check fixed timed out after 5s"),
            "{error:#}"
        );
        drop(wt);
        assert!(fx.asks.moved_round().is_none(), "nothing was kept");
        assert!(retry.put_off(&error, DELAYS));
        assert!(
            retry
                .scheduled()
                .message()
                .contains("the last try stopped for the machine: check fixed timed out"),
            "{}",
            retry.scheduled().message()
        );
        assert!(retry.put_off(&plain(), DELAYS));
        assert!(!retry.put_off(&plain(), DELAYS) && retry.stops_exhausted());
        fx.agent.shutdown().await;
    }

    /// Issue #3365: a round's built-in `deps` check that times out while the worker is loaded
    /// waits for the machine without a try, keeping what its model changed, as its other checks
    /// do.
    #[tokio::test]
    async fn a_deps_check_that_times_out_on_a_loaded_worker_waits_for_the_machine() {
        let mut fx = TimingOut::new(Staller::new(0, false, None)).await;
        // A package with a lockfile for deps to update, at the pull request's head.
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(fx.repo.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let files = [
            (
                "Cargo.toml",
                "[package]\nname = \"deps_timeout\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                 [workspace]\n",
            ),
            (
                "Cargo.lock",
                "version = 3\n\n[[package]]\nname = \"deps_timeout\"\nversion = \"0.1.0\"\n",
            ),
            ("src/lib.rs", ""),
        ];
        std::fs::create_dir_all(fx.repo.path().join("src")).unwrap();
        for (file, text) in files {
            std::fs::write(fx.repo.path().join(file), text).unwrap();
        }
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "package"]);
        fx.head = git(&["rev-parse", "HEAD"]);
        fx.signed
            .checks
            .insert(0, passed_check(crate::spec::DEPS, "built-in deps"));
        let inner = &fx.agent.inner;
        let _own = inner.take_slot(&fx.requester, 7, None).await;
        let _other = inner
            .take_slot(&SecretKey::generate().public(), 99, None)
            .await;

        let (wt, carried) = fx.worktree().await;
        let mut retry = RetryRound::default();
        let Err(error) = fx
            .run_within(&wt, &mut retry, carried, Duration::ZERO)
            .await
        else {
            panic!("the deps check timed out");
        };
        assert_eq!(
            error
                .downcast_ref::<MachineStop>()
                .map(|stop| stop.0.as_str()),
            Some(
                "check deps timed out after 0s while the machine was loaded (all 2 of its task \
                 slots were in use); the next try checks the same work again, without running \
                 the model"
            ),
            "{error:#}"
        );
        assert!(retry.loaded.is_some());
        drop(wt);
        assert!(fx.asks.moved_round().is_some(), "the model's work is kept");
        fx.agent.shutdown().await;
    }

    /// Issue #1677: the card says a run stopped at its 60-minute limit timed out after 60
    /// minutes, though it ended a moment after the limit, and a run under a minute in whole
    /// seconds.
    #[test]
    fn a_timed_out_run_is_said_to_take_the_whole_minutes_it_reached() {
        assert_eq!(took_words(Duration::from_millis(3_600_400)), "60 minutes");
        assert_eq!(took_words(Duration::from_secs(3_659)), "60 minutes");
        assert_eq!(took_words(Duration::from_millis(59_900)), "59 seconds");
    }

    /// A `task-checks` program in `dir` that fails as it starts, as one of another release
    /// that doesn't know an argument it is given does: it says so on stderr and exits 2.
    fn failing_task_checks(dir: &Path) -> PathBuf {
        const SAID: &str = "error: unexpected argument '--named-tests' found";
        if cfg!(windows) {
            let path = dir.join("task-checks.cmd");
            let script = format!("@echo off\r\n>&2 echo {SAID}\r\nexit /b 2\r\n");
            std::fs::write(&path, script).unwrap();
            path
        } else {
            let path = dir.join("task-checks");
            std::fs::write(&path, format!("#!/bin/sh\necho \"{SAID}\" >&2\nexit 2\n")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let executable = std::fs::Permissions::from_mode(0o755);
                std::fs::set_permissions(&path, executable).unwrap();
            }
            path
        }
    }

    /// Issue #2781: a round whose `task-checks` program fails as it starts runs its model
    /// without the checks tool, and its prompt doesn't promise it. The round's progress and
    /// its result say why: the program's exit code and its first line on stderr.
    #[tokio::test]
    async fn a_round_whose_checks_tool_fails_at_start_says_why_and_its_prompt_has_no_run_check() {
        let bin = tempfile::tempdir().unwrap();
        let program = failing_task_checks(bin.path());
        let fx = TimingOut::with_settings(Staller::new(0, false, None), Some(program), None).await;
        let (wt, carried) = fx.worktree().await;
        let fixed = fx
            .run(&wt, &mut RetryRound::default(), carried)
            .await
            .unwrap();
        let why = "checks tool unavailable: task-checks exited 2 at start: error: unexpected \
                   argument '--named-tests' found";
        assert_eq!(fx.checks_tool().as_deref(), Some(why));
        assert!(
            fixed.details.contains(&format!(
                "Its model worked without the checks tool ({why})."
            )),
            "{}",
            fixed.details
        );
        let seen = fx.model.seen.lock().unwrap().clone();
        let [(prompt, _)] = seen.as_slice() else {
            panic!("one model run: {seen:?}");
        };
        assert!(!prompt.contains(crate::checks_mcp::TOOL), "{prompt}");
        assert!(
            prompt.contains(crate::evidence::DOCS_ONLY_GUIDANCE),
            "{prompt}"
        );
        drop(wt);
        fx.agent.shutdown().await;
    }

    /// Issue #2781: a round its worker can't offer the checks tool, as it has no `task-checks`
    /// program, says so in its progress, and why; its result doesn't count it as a failure.
    #[tokio::test]
    async fn a_round_not_offered_the_checks_tool_says_why_in_its_progress() {
        let fx = TimingOut::new(Staller::new(0, false, None)).await;
        let (wt, carried) = fx.worktree().await;
        let fixed = fx
            .run(&wt, &mut RetryRound::default(), carried)
            .await
            .unwrap();
        assert_eq!(
            fx.checks_tool().as_deref(),
            Some("checks tool not offered: no task-checks program")
        );
        assert!(!fixed.details.contains("checks tool"), "{}", fixed.details);
        drop(wt);
        fx.agent.shutdown().await;
    }

    /// Issue #1943: while a pull request step's round merges its base branch in, each progress
    /// it reports says so, whichever part of the round sends it (the merge, its model resolving
    /// conflicts), as its requester's timeout leaves that time out. Before and after the
    /// round, none does.
    #[tokio::test]
    async fn a_round_merging_the_base_branch_says_so_in_each_progress_it_reports() {
        let config = crate::agent::tests::local_peer("w1");
        let (agent, _events) = crate::agent::Agent::bind(config).await.unwrap();
        let inner = &agent.inner;
        let requester = SecretKey::generate().public();
        let url = "https://github.com/acme/app/pull/7";
        let pull = crate::pulls::retry::PullRef {
            number: 7,
            url: url.to_owned(),
        };
        let notify = Arc::new(tokio::sync::Notify::new());
        let asks = Arc::new(PullAsks::default());
        inner
            .served
            .lock()
            .unwrap()
            .pulls
            .insert((requester, 7), (pull, notify, asks));
        let opened = Opened {
            number: 7,
            url: url.to_owned(),
            state: "OPEN".to_owned(),
            existed: true,
            proof: false,
            description_note: None,
        };
        let said = || {
            let progress = inner.last_progress.lock().unwrap();
            progress.get(&(requester, 7)).map(|p| p.merging)
        };
        let waiting = "waiting for GitHub checks on `abc1234`";
        inner.pull_progress(&requester, 7, &opened, waiting);
        assert_eq!(said(), Some(false));
        {
            let _merging = MergingRound::start(inner.pull_asks(&requester, 7));
            let merge = "conflict update: merging main at `def5678` into feature";
            inner.pull_progress(&requester, 7, &opened, merge);
            assert_eq!(said(), Some(true));
            let resolving = "conflict update with main at `def5678` · attempt 1 of 2: the \
                             model is resolving pull request conflicts";
            inner.send_progress(&requester, 7, Progress::new(Phase::Running, resolving));
            assert_eq!(said(), Some(true));
        }
        inner.pull_progress(&requester, 7, &opened, waiting);
        assert_eq!(said(), Some(false));
        agent.shutdown().await;
    }
}
