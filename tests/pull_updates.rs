//! Pull request maintenance against fake `gh` and a real local git remote.

mod common;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use common::wait;
use proofkin::evidence::{CheckResult, Evidence, EvidenceKind};
use proofkin::github::{CloneUpdate, GithubCredentials, Repo, RepoStore, TaskBase};
use proofkin::plan::{
    MoveAsk, Plan, RunCancellation, RunContext, RunMoves, SentStep, SentWork, SquadStore,
    StepState, Target, move_refusal, run_plan, run_plan_with,
};
use proofkin::profile::{GithubAuth, PlanMerge};
use proofkin::protocol::{Origin, Phase, WaitCounts, Waiting};
use proofkin::pulls::retry::PullRef;
use proofkin::pulls::{
    Asked, CommitStatus, FailedCheck, Opened, ProfilePulls, PullRequestAsk, PullRequests,
    PullTakeover, Review, ReviewThreads, Status, body,
};
use proofkin::resume::{self, Ask, ReadyResume, automatic::Retrier};
use proofkin::runs::{RunRecord, unix_now};
use proofkin::shares::Share;
use proofkin::worktree::{Worktree, read_note};
use proofkin::{
    Access, Agent, AgentConfig, Executor, LlmTask, Network, Profile, Provider, Ran, SecretKey,
    TaskContext, TrustedPeer,
};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::time::{sleep, timeout};

const BRANCH: &str = "p2p/boss/1";
const CHECK: &str = "both-intents";

/// The next progress of `updates` that says `wanted`.
async fn next_update(updates: &mut UnboundedReceiver<(String, String)>, wanted: &str) -> String {
    timeout(wait(), async {
        loop {
            let (_, text) = updates.recv().await.expect("the step ended");
            if text.contains(wanted) {
                break text;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no progress said {wanted:?}"))
}
const WORKER_FAILURE: &str =
    r#"node -e "console.error('error: worker setup'); process.exitCode = 1""#;
const DEFERRED_CHECK: &str = concat!(
    "both-intents fails on this worker without the change too: error: worker setup; ",
    "the pull request's CI checks it",
);
const RUN: &str = "retry-test";
const OTHER_REPO: &str = "acme/another-app";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Clean,
    Resolved,
    StaleBase,
    StatusRefused,
    Markers,
    CheckFailure,
    CheckTimeout,
    ReviewBaseline,
    ReviewRegression,
    CiBaseline,
    ManualRetry,
    RetryProgress,
    ResumeStopped,
    RetryOnNewBase,
    RetryOnNewHead,
    Off,
    NoModel,
    Retargeted,
    Rewritten,
    WaitLoad,
    Takeover,
    AutomaticTakeover,
    TakeoverRewritten,
    BossMerge,
    BossNoChecks,
    /// The head's only GitHub Actions run ended in startup_failure (#1367), and GitHub doesn't
    /// let the boss read which workflow's run it was.
    BossCiNotStarted,
    BossConflicts,
    BossFailedChecks,
    BossOpenThread,
    BossOwner,
    BossPaused,
    /// Main is failing (#3), and the plan is tracked on that issue by its number alone, in the
    /// repository its folder's is mapped to rather than the linked tracker (#4183).
    BossFixesMain,
    WrongReportedRepo,
    WrongSavedRepo,
    LegacyReceipt,
    /// The resolution passes only with a fix commit after the merge, in a file outside it.
    FixCommit,
    /// The fix commit after the merge still fails the checks.
    FixFails,
    /// The resolution changes a file outside the conflicts; its fix fails the checks.
    OutsideFails,
    /// Both sides only added claims to `evidence/claims.json`, with a clashing id.
    Claims,
    Paused,
    /// Without checks, the resolution changes a file outside the conflicts: the guard refuses it.
    OutsideGuard,
    /// The model fails in both attempts.
    ModelFails,
    /// The folder has `fmt` and `clippy` checks besides the suite (`both-intents`, which
    /// fails if it runs): the conflict round runs only those two and leaves the suite to CI.
    LintsOnly,
    /// The step is paused while its conflict round's model runs: the round stops and drops
    /// its work, and a new round runs once the step is resumed (#1309).
    PausedRound,
    /// The plan's owner moves the step to another peer while its conflict round's model runs
    /// on the worker: that round stops, and the other peer takes the pull request over and
    /// goes on with a new round (#1309).
    MovedRound,
    /// The boss restarted after the plan's owner moved the step to `replacement`, which took
    /// the worker's pull request over; the owner then moves it to `replacement2` (#1519).
    MovedAgain,
    /// The plan's owner asks to move the step to a peer whose folder is linked to another
    /// repository, which can't take its pull request over (#1519).
    Unmovable,
    /// The worker that opened the pull request drops while it follows it, and the plan's
    /// owner moves the step to `replacement` while the boss waits for the worker (#1519).
    MovedDropped,
    /// The worker's conflict round on a squad's pull request step queues for a free slot, its
    /// two slots taken by other tasks: the boss moves the step to `replacement`, an idle member
    /// of the squad, not to `paused`, which it paused, and the replacement takes the pull
    /// request over and runs the round at once (#1670).
    QueuedRound,
    /// Its owner held the merge of `ship` before the worker stopped: the run that resumes
    /// automatically holds it too, until released (#2454).
    HeldMerge,
    /// Its owner held step `ship` before the worker stopped: the run their Resume starts holds
    /// it too, until resumed (#2454).
    HeldStep,
    /// The run held the merge of a step its plan no longer has: `ship` holds its merge itself
    /// when the run resumes, until released (#2454).
    HeldFallback,
    /// As `HeldMerge`, but the stopped run's record kept no holds (saved before #2454): the
    /// run its owner's Resume starts holds the merge the audit log says it held, until
    /// released.
    HeldAudited,
    /// The boss's merge queue asks for main merged in, which merges cleanly: the round runs
    /// the step's own check, and leaves the suite and the folder's pull request check to CI
    /// (#2849), whose CI runs the suite.
    UpdateOwnChecks,
    /// As `UpdateOwnChecks`, but the folder's CI doesn't run its tests: the round runs the
    /// step's own `test` too, and says so.
    UpdateSuiteWithoutCi,
    /// As `UpdateOwnChecks`, but the step's own check fails on the worker at main too.
    UpdateWorkerFailure,
    /// As `UpdateOwnChecks`, but the merge breaks the step's own check: a fix commit follows.
    UpdateMergeBreaks,
    /// The pull request merges while its update round runs, which then pushes nothing; the
    /// worker's next look at it is an hour away (#2805).
    UpdateMergedMeanwhile,
    /// Main moved on after the step's work was committed: the step opens its pull request
    /// with main merged in, checked with the step's own check (#2804).
    OpenMerged,
    /// As `OpenMerged`, but CI failed on main's new commit: the step opens its pull request
    /// without it, and says why (#2804).
    OpenBaseFailed,
    OpenChangedTimeout,
    OpenChangedFails,
    OpenBuildFails,
    OpenLoaded,
    /// As `UpdateOwnChecks`, but main moves on again while the round checks its merge: the
    /// round merges that too right before its push (#2804).
    UpdateMainMovesAgain,
    /// A review round's model runs while main moves on: the round merges it right before
    /// its push (#2804).
    ReviewMainMoves,
    /// A CI fix's model runs while main moves on: the round merges it right before its push
    /// (#2804).
    CiMainMoves,
    /// A review round's model runs while main moves on with a change that conflicts with its
    /// fix: the round's model resolves the conflict before its one push (#2973).
    ReviewMainConflicts,
    /// As `ReviewMainConflicts`, but the round's model fails to resolve the conflict: the push
    /// leaves main out, and the step's conflict round merges it next (#2973).
    ReviewMainConflictsFails,
    /// As `ReviewMainConflictsFails`, but the round's model resolves the conflict dropping the
    /// review fix, so the step's check fails on its resolution (#2973).
    ReviewMainConflictsUnchecked,
    /// As `ReviewMainConflictsFails`, but the round's model's resolution also changes a file
    /// main changed without a conflict (#2973).
    ReviewMainConflictsOutside,
    /// As `ReviewMainConflicts`, but the provider's sign-in fails as the round's model resolves
    /// the conflict: the round waits, and its next try goes on with its checked fix (#4476).
    ReviewMainConflictsSignedOut,
}

/// The README a model's resolution of the review fix's conflict with main writes (#2973).
const REVIEW_AND_MAIN: &str = "review fixed and main moved";

/// Main moves on, with a file no pull request changes: its new commit.
fn move_main(seed: &Path, file: &str) -> String {
    commit(seed, file, "main\n", "Main moves");
    git(seed, &["push", "-q", "origin", "main"]);
    git(seed, &["rev-parse", "HEAD"])
}

/// The prompt of a task that only holds one of the worker's task slots until it is cancelled.
const HOLD_SLOT: &str = "Hold one of the worker's task slots";

/// Whether the round a test stops (#1309) started, and was dropped.
static ROUND_STARTED: AtomicBool = AtomicBool::new(false);
static ROUND_DROPPED: AtomicBool = AtomicBool::new(false);

/// Notes, when dropped, that the round holding it was.
struct DroppedRound;

impl Drop for DroppedRound {
    fn drop(&mut self) {
        ROUND_DROPPED.store(true, Ordering::SeqCst);
    }
}

impl Case {
    fn opens_on_merge(self) -> bool {
        matches!(
            self,
            Self::OpenMerged
                | Self::OpenBaseFailed
                | Self::OpenChangedTimeout
                | Self::OpenChangedFails
                | Self::OpenBuildFails
                | Self::OpenLoaded
        )
    }

    fn fixes_merge(self) -> bool {
        matches!(self, Self::FixCommit | Self::FixFails | Self::OutsideFails)
    }

    fn reviews(self) -> bool {
        matches!(
            self,
            Self::ReviewBaseline
                | Self::ReviewRegression
                | Self::ReviewMainMoves
                | Self::ReviewMainConflictsSignedOut
                | Self::ReviewMainConflicts
                | Self::ReviewMainConflictsFails
                | Self::ReviewMainConflictsUnchecked
                | Self::ReviewMainConflictsOutside
        )
    }

    /// Main moves on with a change that conflicts with the review fix (#2973).
    fn review_conflicts(self) -> bool {
        matches!(
            self,
            Self::ReviewMainConflictsSignedOut
                | Self::ReviewMainConflicts
                | Self::ReviewMainConflictsFails
                | Self::ReviewMainConflictsUnchecked
                | Self::ReviewMainConflictsOutside
        )
    }

    fn fixes_ci(self) -> bool {
        matches!(self, Self::WaitLoad | Self::CiBaseline | Self::CiMainMoves)
    }

    /// The repository's plan conventions say `checks: ci`: its pull requests' CI runs the
    /// checks, which a review round's or CI fix's prompt then says (#1583).
    fn checks_in_ci(self) -> bool {
        matches!(self, Self::ReviewBaseline | Self::CiBaseline)
    }

    fn stops_after_opening(self) -> bool {
        self.takeover()
            || matches!(
                self,
                Self::BossMerge
                    | Self::BossPaused
                    | Self::BossFixesMain
                    | Self::BossNoChecks
                    | Self::BossCiNotStarted
                    | Self::BossConflicts
                    | Self::BossFailedChecks
                    | Self::BossOpenThread
                    | Self::BossOwner
                    | Self::WrongReportedRepo
                    | Self::WrongSavedRepo
                    | Self::LegacyReceipt
                    | Self::MovedRound
                    | Self::MovedAgain
                    | Self::Unmovable
                    | Self::MovedDropped
                    | Self::QueuedRound
                    | Self::HeldMerge
                    | Self::HeldStep
                    | Self::HeldFallback
                    | Self::HeldAudited
            )
    }

    /// The holds the stopped run had when it ended (#2454).
    fn holds(self) -> Option<proofkin::plan::RunHolds> {
        let pause = |at| proofkin::plan::Pause {
            by: "you".into(),
            at,
            from: Some(proofkin::audit::MergeHoldFrom::WebUi),
            place: None,
        };
        let mut holds = proofkin::plan::RunHolds::default();
        match self {
            Self::HeldMerge => holds.merges.insert("ship".into(), pause(1_765_000_000)),
            Self::HeldStep => holds.steps.insert("ship".into(), pause(1_765_000_100)),
            Self::HeldFallback => holds.merges.insert("gone".into(), pause(1_765_000_200)),
            Self::HeldAudited => holds.merges.insert("ship".into(), pause(1_765_000_300)),
            _ => return None,
        };
        Some(holds)
    }

    fn takeover(self) -> bool {
        matches!(
            self,
            Self::Takeover | Self::AutomaticTakeover | Self::TakeoverRewritten
        )
    }
}

struct Resolver {
    case: Case,
    gh: PathBuf,
    calls: AtomicUsize,
    finish_ci: Notify,
    /// The clone the model pushes main from while it runs (#2804).
    main: Option<PathBuf>,
}

#[async_trait]
impl Executor for Resolver {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
        if task.prompt == HOLD_SLOT {
            return std::future::pending().await;
        }
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(task.attempts, Some(2));
        if self.case == Case::OutsideGuard {
            assert!(task.checks.is_empty());
        } else if self.case == Case::LintsOnly {
            assert_eq!(task.checks, ["fmt", "clippy"]);
            assert!(
                task.prompt.contains(
                    "After you finish, the worker checks the merge with `fmt`, `clippy`, and \
                     the pull request's CI runs the tests. Don't build or run the tests \
                     yourself, and don't try other toolchains or other ways to run them."
                ),
                "{}",
                task.prompt
            );
        } else {
            assert_eq!(task.checks, [CHECK]);
        }
        if self.case.review_conflicts()
            && task
                .prompt
                .contains("## Merge conflicts with the repository")
        {
            // Main's conflicting commit, merged right before the review round's push: the
            // round's model resolves it, or fails to, as a conflict round's would (#2973). The
            // conflict round that follows a failed one resolves it.
            assert!(task.prompt.contains("`README.md`"), "{}", task.prompt);
            let readme = ctx.workspace.join("README.md");
            let text = fs::read_to_string(&readme)?;
            for want in ["<<<<<<<", "review fixed", "main moved"] {
                assert!(text.contains(want), "missing {want:?} in {text}");
            }
            if self.case == Case::ReviewMainConflictsSignedOut && n == 1 {
                anyhow::bail!(
                    "Copilot task failed: Authorization error. Your credentials may be expired \
                     or invalid."
                );
            }
            if self.case == Case::ReviewMainConflictsFails && n <= 2 {
                anyhow::bail!("the model crashed");
            }
            // The late merge's resolution, its model's first run after the review fix's.
            let late = n == 1;
            let resolved = if self.case == Case::ReviewMainConflictsUnchecked && late {
                "main moved"
            } else {
                REVIEW_AND_MAIN
            };
            fs::write(readme, readme_with(resolved, "last"))?;
            if self.case == Case::ReviewMainConflictsOutside && late {
                fs::write(ctx.workspace.join("from-main.txt"), "edited\n")?;
            }
            return Ok(Ran::new(
                "Resolved the conflict with main",
                Some("fake-model".into()),
            ));
        }
        if self.case.reviews() {
            assert_worker_check_guidance(&task.prompt);
            assert_round_tests(&task.prompt, self.case.checks_in_ci());
            let tests = if self.case.checks_in_ci() {
                "the tests you add or change"
            } else {
                "the tests the change touches"
            };
            assert!(
                task.prompt.contains(&format!(
                    "Then run the checks and {tests}, and keep it only if they pass."
                )),
                "{}",
                task.prompt
            );
            assert!(task.prompt.contains("## Pull request review comments"));
            if n > 0 {
                assert!(task.prompt.contains("### Check `both-intents`"));
            }
            fs::write(
                ctx.workspace.join("README.md"),
                readme_with("review fixed", "last"),
            )?;
            if self.case == Case::ReviewMainMoves {
                move_main(self.main.as_ref().unwrap(), "from-main.txt");
            }
            if self.case.review_conflicts() {
                let main = self.main.as_ref().unwrap();
                if self.case == Case::ReviewMainConflictsOutside {
                    move_main(main, "from-main.txt");
                }
                commit(
                    main,
                    "README.md",
                    &readme_with("main moved", "last"),
                    "Main moves",
                );
                git(main, &["push", "-q", "origin", "main"]);
            }
            return Ok(Ran::new(
                r#"[{"thread_id":"review-1","answer":"fixed","reply":"Updated the README."}]"#,
                None,
            ));
        }
        if self.case.fixes_ci() {
            assert_worker_check_guidance(&task.prompt);
            assert_round_tests(&task.prompt, self.case.checks_in_ci());
            assert!(task.prompt.contains("Fix a failing pull request check"));
            assert!(task.prompt.contains("fake CI failure"));
            if n == 0 {
                self.finish_ci.notified().await;
            } else {
                assert_eq!(self.case, Case::CiBaseline);
                assert!(task.prompt.contains("### Check `both-intents`"));
            }
            fs::write(
                ctx.workspace.join("README.md"),
                readme_with("both intents", "last"),
            )?;
            if self.case == Case::CiMainMoves {
                move_main(self.main.as_ref().unwrap(), "from-main.txt");
            }
            return Ok(Ran::new("Reason: fixed the failed check", None));
        }
        if task
            .prompt
            .contains("## Fix a merge that breaks the pull request")
        {
            // A resolution that changed files outside the conflicts goes to its fix unchecked.
            assert_eq!(
                task.prompt.contains("### Check `both-intents`"),
                self.case != Case::OutsideFails || n > 1
            );
            assert!(task.prompt.contains("Fix the cause in any file"));
            assert_eq!(
                task.prompt.contains("also changed `helper.txt`"),
                self.case == Case::OutsideFails
            );
            let readme = ctx.workspace.join("README.md");
            let helper = ctx.workspace.join("helper.txt");
            match self.case {
                Case::FixCommit => fs::write(helper, "name\nci_checks\n")?,
                Case::UpdateMergeBreaks => fs::write(ctx.workspace.join("fixed.txt"), "fixed\n")?,
                Case::FixFails | Case::OutsideFails => fs::write(helper, "name\nwrong\n")?,
                Case::CheckFailure => fs::write(readme, readme_with("still not fixed", "last"))?,
                Case::ManualRetry | Case::RetryProgress | Case::ResumeStopped => fs::write(
                    readme,
                    readme_with("broken-lib::merge::keeps_theirs", "last"),
                )?,
                case => panic!("no fix commit for {case:?}"),
            }
            return Ok(Ran::new(
                "Reason: named the field main added",
                Some("fake-model".into()),
            ));
        }
        assert!(
            task.prompt
                .contains("## Merge conflicts with the repository")
        );
        assert!(task.prompt.contains("`README.md`"));
        assert!(task.prompt.contains("keeping both sides' intent"));
        assert!(task.prompt.contains("Change nothing else"));
        let readme = ctx.workspace.join("README.md");
        if n.is_multiple_of(2) {
            let text = fs::read_to_string(&readme)?;
            assert!(text.contains("<<<<<<<"), "not in the conflicting worktree");
        }
        // The round a test stops runs until it is dropped (#1309).
        if self.case == Case::MovedRound || (self.case == Case::PausedRound && n == 0) {
            let _dropped = DroppedRound;
            ROUND_STARTED.store(true, Ordering::SeqCst);
            std::future::pending::<()>().await;
        }
        if self.case == Case::Resolved {
            let calls = status_calls(&self.gh);
            let (commit, status) = calls.last().expect("no pending status while resolving");
            assert_eq!(commit, &git(&ctx.workspace, &["rev-parse", "HEAD"]));
            assert_eq!(status["state"], "pending");
            assert_eq!(
                status["description"],
                format!("Merging main: resolving conflicts in README.md, then {CHECK}")
            );
        }
        match self.case {
            Case::Resolved
            | Case::StaleBase
            | Case::StatusRefused
            | Case::Retargeted
            | Case::FixCommit
            | Case::FixFails
            | Case::LintsOnly
            | Case::PausedRound => {
                fs::write(readme, readme_with("both intents", "last"))?;
                if self.case == Case::Retargeted {
                    let path = self.gh.join("answer.json");
                    let mut reply: Value = serde_json::from_slice(&fs::read(&path)?)?;
                    reply["data"]["repository"]["pullRequest"]["baseRefName"] = json!("release");
                    fs::write(path, reply.to_string())?;
                }
            }
            Case::OutsideFails | Case::OutsideGuard => {
                fs::write(readme, readme_with("both intents", "last"))?;
                fs::write(ctx.workspace.join("helper.txt"), "name\nedited\n")?;
            }
            Case::ModelFails => anyhow::bail!("the model crashed"),
            Case::CheckFailure => {
                fs::write(readme, readme_with("not fixed", "last"))?;
            }
            Case::CheckTimeout => {
                let text = if n == 0 { "slow-check" } else { "both intents" };
                fs::write(readme, readme_with(text, "last"))?;
            }
            Case::ManualRetry | Case::RetryProgress | Case::ResumeStopped => {
                let text = match n {
                    0 => "broken-lib::merge::keeps_ours",
                    _ => "both intents",
                };
                fs::write(readme, readme_with(text, "last"))?;
            }
            Case::RetryOnNewHead if n >= 2 => {
                fs::write(readme, readme_with("both intents", "last"))?;
            }
            Case::Markers | Case::RetryOnNewBase | Case::RetryOnNewHead => {
                if !n.is_multiple_of(2) {
                    assert!(task.prompt.contains("left conflict markers"));
                }
            }
            case => panic!("the model shouldn't run for {case:?}"),
        }
        Ok(Ran::new(
            "Tried to resolve the conflict",
            Some("fake-model".into()),
        ))
    }
}

// Real GitHub adapter with short polls and counters so the test doesn't need fixed sleeps.
struct FastPulls {
    inner: ProfilePulls,
    case: Case,
    polled: AtomicUsize,
    commented: AtomicUsize,
}

#[async_trait]
impl PullRequests for FastPulls {
    async fn open(
        &self,
        share: &str,
        ask: &PullRequestAsk,
        issues: &[String],
        asked: &Asked,
    ) -> Result<Opened> {
        self.inner.open(share, ask, issues, asked).await
    }

    fn opens_on_merge(&self, share: &str) -> bool {
        self.case.opens_on_merge() && self.inner.opens_on_merge(share)
    }

    async fn open_at(
        &self,
        share: &str,
        ask: &PullRequestAsk,
        issues: &[String],
        asked: &Asked,
        head: Option<&str>,
    ) -> Result<(Opened, bool)> {
        let opened = self.inner.open_at(share, ask, issues, asked, head).await?;
        // GitHub reports the pull request it opened at the merge the step pushed (#2804).
        if self.case.opens_on_merge()
            && let Some(head) = head.filter(|_| opened.1)
        {
            let gh = PathBuf::from(std::env::var_os(GH_DIR).unwrap());
            reply(&gh, "OPEN", "UNKNOWN", head, head);
        }
        Ok(opened)
    }

    async fn find(&self, share: &str, ask: &PullRequestAsk) -> Result<Option<Opened>> {
        self.inner.find(share, ask).await
    }

    async fn status(&self, share: &str, number: u64) -> Result<Status> {
        let status = self.inner.status(share, number).await?;
        self.polled.fetch_add(1, Ordering::SeqCst);
        Ok(status)
    }

    async fn update_description(
        &self,
        share: &str,
        number: u64,
        head: &body::HeadChecks,
    ) -> Result<body::Update> {
        self.inner.update_description(share, number, head).await
    }

    async fn merged_evidence(
        &self,
        share: &str,
        number: u64,
        branch: &str,
    ) -> Result<Option<proofkin::pulls::MergedPullRequest>> {
        self.inner.merged_evidence(share, number, branch).await
    }

    async fn review_threads(
        &self,
        share: &str,
        id: &str,
        history: bool,
    ) -> Result<Option<ReviewThreads>> {
        if self.case.reviews() {
            self.inner.review_threads(share, id, history).await
        } else {
            Ok((self.case.fixes_ci() || self.case.takeover()).then(ReviewThreads::default))
        }
    }

    async fn reply_to_review(&self, share: &str, thread: &str, body: &str) -> Result<()> {
        self.inner.reply_to_review(share, thread, body).await
    }

    async fn resolve_review(&self, share: &str, thread: &str) -> Result<()> {
        self.inner.resolve_review(share, thread).await
    }

    async fn failed_check(
        &self,
        share: &str,
        number: u64,
        head: &str,
        labels: &[String],
    ) -> Result<Option<FailedCheck>> {
        self.inner.failed_check(share, number, head, labels).await
    }

    async fn merge_repository(&self, share: &str) -> Result<(Repo, GithubCredentials)> {
        self.inner.merge_repository(share).await
    }

    async fn comment(&self, share: &str, id: &str, body: &str) -> Result<()> {
        self.inner.comment(share, id, body).await?;
        self.commented.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn set_commit_status(
        &self,
        share: &str,
        commit: &str,
        state: CommitStatus,
        description: &str,
    ) -> Result<()> {
        self.inner
            .set_commit_status(share, commit, state, description)
            .await
    }

    async fn request_reviews(&self, share: &str, number: u64, logins: &[String]) -> Vec<Review> {
        self.inner.request_reviews(share, number, logins).await
    }

    async fn update(&self, share: &str, max_age: Duration) -> Result<CloneUpdate> {
        self.inner.update(share, max_age).await
    }

    async fn task_base(&self, share: &str, base: &str) -> Result<TaskBase> {
        self.inner.task_base(share, base).await
    }

    fn poll(&self) -> Duration {
        if self.case == Case::UpdateMergedMeanwhile {
            Duration::from_secs(3600)
        } else {
            Duration::from_millis(50)
        }
    }

    fn maintenance_retry_delays(&self) -> [Duration; 2] {
        [Duration::from_secs(2), Duration::from_secs(3)]
    }

    fn maintenance_check_timeout(&self) -> Duration {
        if matches!(
            self.case,
            Case::CheckTimeout | Case::OpenChangedTimeout | Case::OpenLoaded
        ) {
            Duration::from_secs(3)
        } else {
            proofkin::evidence::CHECK_TIMEOUT
        }
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_at("-C", dir, args)
}

fn bare_git(dir: &Path, args: &[&str]) -> String {
    git_at("--git-dir", dir, args)
}

fn git_at(location_flag: &str, dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg(location_flag)
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn commit(dir: &Path, path: &str, text: &str, subject: &str) {
    fs::write(dir.join(path), text).unwrap();
    git(dir, &["add", "--", path]);
    git(
        dir,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@test",
            "commit",
            "-qm",
            subject,
        ],
    );
}

fn readme_with(first: &str, last: &str) -> String {
    format!("{first}\nline two\nline three\n{last}\n")
}

fn claims_with(claims: &[(&str, &str)]) -> String {
    let claims: Vec<Value> = claims
        .iter()
        .map(|(id, claim)| json!({"id": id, "claim": claim, "tests": []}))
        .collect();
    serde_json::to_string_pretty(&json!({ "claims": claims })).unwrap() + "\n"
}

fn pull_reply(state: &str, mergeable: &str, base: &str, head: &str) -> Value {
    let nodes = json!([{
        "number": 7, "state": state, "headRefOid": head,
        "url": "https://github.com/acme/app/pull/7"
    }]);
    json!({"data": {
        "repository": {
            "pullRequests": {"nodes": nodes},
            "pullRequest": {
                "id": "PR_7", "state": state, "mergeable": mergeable, "baseRefName": "main",
                "baseRefOid": base, "headRefName": BRANCH, "headRefOid": head,
                "baseRef": {"target": {"oid": base}},
                "baseRefChanges": {"totalCount": 0},
                "isCrossRepository": false
            }
        },
        "node": {"reviewThreads": {
            "nodes": [], "pageInfo": {"hasNextPage": false}
        }},
        "addComment": {"clientMutationId": null}
    }})
}

fn reply(gh: &Path, state: &str, mergeable: &str, base: &str, head: &str) {
    let answer = pull_reply(state, mergeable, base, head);
    fs::write(gh.join("answer.json"), answer.to_string()).unwrap();
}

fn reply_with_review(gh: &Path, base: &str, head: &str) {
    let mut answer = pull_reply("OPEN", "MERGEABLE", base, head);
    answer["data"]["node"]["comments"] = json!({
        "nodes": [], "pageInfo": {"hasNextPage": false}
    });
    answer["data"]["node"]["reviewThreads"]["nodes"] = json!([{
        "id": "review-1", "path": "README.md", "line": 1,
        "isResolved": false, "isOutdated": false,
        "comments": {
            "nodes": [{
                "id": "comment-1", "body": "Please update the README.", "diffHunk": "",
                "author": {"login": "copilot-pull-request-reviewer[bot]", "__typename": "Bot"}
            }],
            "pageInfo": {"hasNextPage": false}
        }
    }]);
    answer["data"]["addPullRequestReviewThreadReply"] = json!({"comment": {"id": "reply-1"}});
    answer["data"]["resolveReviewThread"] = json!({"thread": {"isResolved": true}});
    fs::write(gh.join("answer.json"), answer.to_string()).unwrap();
}

fn reply_with_checks(gh: &Path, base: &str, head: &str, rollup: &str) {
    let mut answer = pull_reply("OPEN", "MERGEABLE", base, head);
    answer["data"]["node"]["headRefOid"] = json!(head);
    answer["data"]["node"]["commits"] = json!({"nodes": [{"commit": {
        "oid": head, "committedDate": "2026-12-23T00:43:00Z"
    }}]});
    answer["data"]["node"]["comments"] = json!({
        "nodes": [], "pageInfo": {"hasNextPage": false}
    });
    let repo = &mut answer["data"]["repository"];
    let url = repo["pullRequests"]["nodes"][0]["url"].as_str().unwrap();
    let (repo_url, _) = url.split_once("/pull/").unwrap();
    let failed = json!({
        "name": CHECK, "status": "COMPLETED", "conclusion": "FAILURE", "isRequired": true,
        "detailsUrl": format!("{repo_url}/actions/runs/12/job/713"),
        "checkSuite": {"app": {"slug": "github-actions"}}
    });
    let checks = if rollup == "FAILURE" {
        vec![failed]
    } else {
        Vec::new()
    };
    let pr = &mut repo["pullRequest"];
    pr["isDraft"] = json!(false);
    pr["mergeStateStatus"] = json!("UNSTABLE");
    pr["commits"] = json!({"nodes": [{"commit": {
        "oid": head,
        "statusCheckRollup": {
            "state": rollup,
            "contexts": {"nodes": checks, "pageInfo": {"hasNextPage": false}}
        }
    }}]});
    fs::write(gh.join("answer.json"), answer.to_string()).unwrap();
}

fn comments(gh: &Path) -> Vec<String> {
    let calls = fs::read_to_string(gh.join("calls.jsonl")).unwrap();
    assert!(
        calls.contains("state mergeable"),
        "didn't ask for mergeability: {calls}"
    );
    calls
        .lines()
        .filter_map(|line| {
            let call: Value = serde_json::from_str(line).ok()?;
            if !call["query"].as_str()?.contains("addComment") {
                return None;
            }
            assert_eq!(call["variables"]["id"], "PR_7");
            Some(call["variables"]["body"].as_str().unwrap().to_owned())
        })
        .collect()
}

fn status_calls(gh: &Path) -> Vec<(String, Value)> {
    let calls = fs::read_to_string(gh.join("statuses.jsonl")).unwrap();
    let mut lines = calls.lines().map(str::trim).filter(|line| !line.is_empty());
    let mut statuses = Vec::new();
    while let Some(endpoint) = lines.next() {
        let commit = endpoint.strip_prefix("repos/acme/app/statuses/").unwrap();
        let status: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(status["context"], "proofkin");
        statuses.push((commit.to_owned(), status));
    }
    statuses
}

async fn wait_for(case: Case, what: &str, ready: impl Fn() -> bool) {
    timeout(wait(), async {
        while !ready() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{case:?}: timed out waiting for {what}"));
}

// Separate processes keep the fake gh and its state private to each test.
fn with_fake_gh(test: &str, cases: &[Case]) {
    with_fake_gh_run(test, async |gh| {
        for &case in cases {
            run_case(gh, case).await;
        }
    });
}

/// The fake GitHub CLI's folder, in the process [`with_fake_gh_run`] runs a test in.
const GH_DIR: &str = "PROOFKIN_TEST_UPDATE_GH_DIR";

fn with_fake_gh_run(test: &str, run: impl AsyncFnOnce(&Path)) {
    if let Some(gh) = std::env::var_os(GH_DIR) {
        // Boxed, as in pull_reviews.rs: `block_on` keeps its future on this test thread's
        // stack, and the futures of these tests are large in debug builds.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(Box::pin(run(Path::new(&gh))));
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let gh = tmp.path();
    let fake = gh.join(if cfg!(windows) { "gh.cmd" } else { "gh" });
    let script = if cfg!(windows) {
        r#"@echo off
if "%~1"=="auth" (
  if "%~4"=="boss-gh" (
    echo boss-token
    exit /b 0
  )
  echo fake-token
  exit /b 0
)
set "ENDPOINT=%~4"
if "%~1"=="api" if "%~2"=="--hostname" if "%ENDPOINT:~0,23%"=="repos/acme/app/compare/" (
  echo {"behind_by":0}
  exit /b 0
)
if "%~1"=="run" if "%~2"=="view" (
  if "%~6"=="--json" if "%~7"=="status,attempt" (
    echo {"status":"completed","attempt":1}
    exit /b 0
  )
  if "%~7"=="--log-failed" (
    echo fake CI failure
    exit /b 0
  )
  exit /b 1
)
if "%~1"=="pr" if "%~2"=="create" (
  if not "%GH_TOKEN%"=="fake-token" exit /b 1
  if not exist "%~dp0create-url.txt" exit /b 1
  echo %~8 >> "%~dp0created-branches.txt"
  findstr "^" >> "%~dp0pr-bodies.txt"
  if exist "%~dp0opened.json" (
    copy /y "%~dp0opened.json" "%~dp0answer.json" > nul || exit /b 1
  )
  type "%~dp0create-url.txt" || exit /b 1
  exit /b 0
)
if "%~1"=="pr" if "%~2"=="merge" (
  if not "%GH_TOKEN%"=="boss-token" exit /b 1
  if not "%~3"=="7" exit /b 1
  if not "%~4"=="--repo" exit /b 1
  if not "%~5"=="github.com/acme/app" exit /b 1
  if not "%~6"=="--merge" exit /b 1
  if not "%~7"=="--match-head-commit" exit /b 1
  echo %~8 >> "%~dp0merge-calls.txt"
  copy /y "%~dp0merged.json" "%~dp0answer.json" > nul || exit /b 1
  exit /b 0
)
if "%~2"=="--method" if "%~3"=="GET" if not "%ENDPOINT:/check-suites=%"=="%ENDPOINT%" (
  if exist "%~dp0startup-failure" (
    echo {"total_count":1,"check_suites":[{"id":900,"status":"completed","conclusion":"startup_failure","app":{"slug":"github-actions"}}]}
  ) else (
    echo {"total_count":0,"check_suites":[]}
  )
  exit /b 0
)
if "%~2"=="--method" if "%~3"=="GET" if "%ENDPOINT%"=="repos/acme/app/actions/jobs/713" (
  if not "%GH_TOKEN%"=="fake-token" exit /b 1
  echo {"id":713,"status":"completed","conclusion":"failure","steps":[]}
  exit /b 0
)
if "%~2"=="--method" if "%~3"=="GET" if not "%ENDPOINT:/pulls/7/files=%"=="%ENDPOINT%" (
  if not "%GH_TOKEN%"=="boss-token" exit /b 1
  echo [{"filename":"README.md"}]
  exit /b 0
)
if "%~2"=="--method" (
  if not "%~3"=="POST" exit /b 1
  if not "%~5"=="--hostname" exit /b 1
  if not "%~6"=="github.com" exit /b 1
  if not "%~7"=="--input" exit /b 1
  if not "%~8"=="-" exit /b 1
  if not "%GH_TOKEN%"=="fake-token" exit /b 1
  echo %~4 >> "%~dp0statuses.jsonl"
  findstr "^" >> "%~dp0statuses.jsonl"
  echo. >> "%~dp0statuses.jsonl"
  if exist "%~dp0refuse-status" goto refused_status
  echo {}
  exit /b 0
)
if exist "%~dp0base-checks.json" goto base_checks
findstr "^" >> "%~dp0calls.jsonl"
echo. >> "%~dp0calls.jsonl"
type "%~dp0answer.json"
goto :eof
:base_checks
rem CI on a base commit the step merges right before a push (#2804): base-checks.json.
set "CALL=%~dp0call-%RANDOM%-%TIME::=%.txt"
findstr "^" > "%CALL%"
type "%CALL%" >> "%~dp0calls.jsonl"
echo. >> "%~dp0calls.jsonl"
set "ANSWER=%~dp0answer.json"
findstr /c:"BatchChecks" "%CALL%" > nul && set "ANSWER=%~dp0base-checks.json"
del "%CALL%"
type "%ANSWER%"
goto :eof
:refused_status
echo gh: Resource not accessible by integration (HTTP 403) 1>&2
exit 1
"#
    } else {
        r#"#!/bin/sh
case "$1" in
  auth) if [ "$4" = boss-gh ]; then echo boss-token; else echo fake-token; fi; exit 0 ;;
  run)
    [ "$2" = view ] || exit 1
    if [ "$6" = --json ] && [ "$7" = status,attempt ]; then
      echo '{"status":"completed","attempt":1}'
    elif [ "$7" = --log-failed ]; then
      echo 'fake CI failure'
    else
      exit 1
    fi
    exit 0 ;;
esac
cd "$(dirname "$0")" || exit 1
if [ "$1" = api ] && [ "$2" = --hostname ]; then
  case "$4" in
    repos/acme/app/compare/*) echo '{"behind_by":0}'; exit 0 ;;
  esac
fi
if [ "$1" = pr ] && [ "$2" = create ]; then
  [ "$GH_TOKEN" = fake-token ] && [ -f create-url.txt ] || exit 1
  echo "$8" >> created-branches.txt
  cat >> pr-bodies.txt || exit 1
  if [ -f opened.json ]; then cp opened.json answer.json || exit 1; fi
  cat create-url.txt
  exit $?
fi
if [ "$1" = pr ] && [ "$2" = merge ]; then
  [ "$GH_TOKEN" = boss-token ] && [ "$3" = 7 ] && [ "$4" = --repo ] || exit 1
  [ "$5" = github.com/acme/app ] && [ "$6" = --merge ] && [ "$7" = --match-head-commit ] || exit 1
  echo "$8" >> merge-calls.txt
  cp merged.json answer.json
  exit $?
fi
if [ "$2" = --method ] && [ "$3" = GET ]; then
  case "$4" in
    repos/acme/app/commits/*/check-suites*)
      if [ -f startup-failure ]; then
        echo '{"total_count":1,"check_suites":[{"id":900,"status":"completed","conclusion":"startup_failure","app":{"slug":"github-actions"}}]}'
      else
        echo '{"total_count":0,"check_suites":[]}'
      fi
      exit 0 ;;
    repos/acme/app/actions/jobs/713)
      [ "$GH_TOKEN" = fake-token ] || exit 1
      echo '{"id":713,"status":"completed","conclusion":"failure","steps":[]}'
      exit 0 ;;
    repos/acme/app/pulls/7/files*)
      [ "$GH_TOKEN" = boss-token ] || exit 1
      echo '[{"filename":"README.md"}]'
      exit 0 ;;
  esac
fi
if [ "$2" = --method ]; then
  [ "$3" = POST ] && [ "$5" = --hostname ] && [ "$6" = github.com ] || exit 1
  [ "$7" = --input ] && [ "$8" = - ] && [ "$GH_TOKEN" = fake-token ] || exit 1
  echo "$4" >> statuses.jsonl
  cat >> statuses.jsonl
  echo >> statuses.jsonl
  if [ -f refuse-status ]; then
    echo 'gh: Resource not accessible by integration (HTTP 403)' >&2
    exit 1
  fi
  echo '{}'
  exit 0
fi
if [ -f base-checks.json ]; then
  # CI on a base commit the step merges right before a push (#2804): base-checks.json.
  body=$(tee -a calls.jsonl)
  echo >> calls.jsonl
  case "$body" in
    *BatchChecks*) cat base-checks.json; exit $? ;;
  esac
  cat answer.json
  exit $?
fi
cat >> calls.jsonl
echo >> calls.jsonl
cat answer.json
"#
    };
    fs::write(
        &fake,
        if cfg!(windows) {
            script.replace('\n', "\r\n")
        } else {
            script.to_owned()
        },
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", test, "--nocapture"]);
    let out = Command::envs(&mut child, [(GH_DIR, gh), ("PROOFKIN_GH", fake.as_path())])
        .env("PROOFKIN_TEST_GH_LOCKS", gh.join("gh-locks"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn pull_request_steps_keep_their_branches_mergeable_or_report_what_needs_a_person() {
    with_fake_gh(
        "pull_request_steps_keep_their_branches_mergeable_or_report_what_needs_a_person",
        &[
            Case::Clean,
            Case::CheckFailure,
            Case::Off,
            Case::NoModel,
            Case::Retargeted,
        ],
    );
}

#[test]
fn a_merge_whose_checks_fail_after_resolving_gets_a_fix_commit_pushed_with_it() {
    with_fake_gh(
        "a_merge_whose_checks_fail_after_resolving_gets_a_fix_commit_pushed_with_it",
        &[Case::FixCommit],
    );
}

#[test]
fn a_fix_commit_that_still_fails_its_checks_waits_for_a_person_naming_the_check() {
    with_fake_gh(
        "a_fix_commit_that_still_fails_its_checks_waits_for_a_person_naming_the_check",
        &[Case::FixFails],
    );
}

#[test]
fn the_wait_after_a_failed_merge_fix_names_files_outside_the_conflicts_and_the_check() {
    with_fake_gh(
        "the_wait_after_a_failed_merge_fix_names_files_outside_the_conflicts_and_the_check",
        &[Case::OutsideFails],
    );
}

#[test]
fn a_claims_conflict_where_both_sides_only_added_claims_resolves_without_a_model() {
    with_fake_gh(
        "a_claims_conflict_where_both_sides_only_added_claims_resolves_without_a_model",
        &[Case::Claims],
    );
}

#[test]
fn a_conflict_round_refused_for_changing_another_file_names_it_and_why() {
    with_fake_gh(
        "a_conflict_round_refused_for_changing_another_file_names_it_and_why",
        &[Case::OutsideGuard],
    );
}

#[test]
fn a_conflict_round_whose_model_failed_says_so_and_offers_another_round() {
    with_fake_gh(
        "a_conflict_round_whose_model_failed_says_so_and_offers_another_round",
        &[Case::ModelFails],
    );
}

/// Issue #1319: a conflict round whose merge `fmt` and `clippy` accept pushes it without
/// running the suite, which it leaves to the pull request's CI, and tells its model not to
/// run the tests or try other ways to.
#[test]
fn a_conflict_round_whose_merge_passes_fmt_and_clippy_pushes_without_running_the_suite() {
    with_fake_gh(
        "a_conflict_round_whose_merge_passes_fmt_and_clippy_pushes_without_running_the_suite",
        &[Case::LintsOnly],
    );
}

#[test]
fn conflict_resolution_reports_pending_and_success_on_github() {
    with_fake_gh(
        "conflict_resolution_reports_pending_and_success_on_github",
        &[Case::Resolved],
    );
}

#[test]
fn unresolved_conflicts_report_failure_on_github() {
    with_fake_gh(
        "unresolved_conflicts_report_failure_on_github",
        &[Case::Markers],
    );
}

#[test]
fn refused_commit_statuses_are_reported_once_and_do_not_stop_the_update() {
    with_fake_gh(
        "refused_commit_statuses_are_reported_once_and_do_not_stop_the_update",
        &[Case::StatusRefused],
    );
}

#[test]
fn conflict_updates_merge_the_fetched_base_instead_of_githubs_old_commit() {
    with_fake_gh(
        "conflict_updates_merge_the_fetched_base_instead_of_githubs_old_commit",
        &[Case::StaleBase],
    );
}

#[test]
fn failed_conflict_updates_retry_only_when_the_fetched_base_moves() {
    with_fake_gh(
        "failed_conflict_updates_retry_only_when_the_fetched_base_moves",
        &[Case::RetryOnNewBase],
    );
}

#[test]
fn a_conflict_update_tries_the_same_base_on_an_adopted_head() {
    with_fake_gh(
        "a_conflict_update_tries_the_same_base_on_an_adopted_head",
        &[Case::RetryOnNewHead],
    );
}

#[test]
fn a_conflict_update_retries_the_same_base_after_a_check_timeout() {
    with_fake_gh(
        "a_conflict_update_retries_the_same_base_after_a_check_timeout",
        &[Case::CheckTimeout],
    );
}

#[test]
fn two_bad_conflict_resolutions_report_the_failed_tests_and_pr_retry_tries_again() {
    with_fake_gh(
        "two_bad_conflict_resolutions_report_the_failed_tests_and_pr_retry_tries_again",
        &[Case::ManualRetry],
    );
}

#[test]
fn conflict_retry_progress_is_set_while_waiting_and_cleared_on_the_next_round() {
    with_fake_gh(
        "conflict_retry_progress_is_set_while_waiting_and_cleared_on_the_next_round",
        &[Case::RetryProgress],
    );
}

#[test]
fn pr_retry_resumes_the_stopped_run_that_opened_the_pull_request() {
    with_fake_gh(
        "pr_retry_resumes_the_stopped_run_that_opened_the_pull_request",
        &[Case::ResumeStopped],
    );
}

#[test]
fn a_pull_request_step_waits_when_the_branch_no_longer_contains_the_signed_work() {
    with_fake_gh(
        "a_pull_request_step_waits_when_the_branch_no_longer_contains_the_signed_work",
        &[Case::Rewritten],
    );
}

#[test]
fn pull_request_steps_report_owner_and_github_waits_except_during_ci_fixes() {
    with_fake_gh(
        "pull_request_steps_report_owner_and_github_waits_except_during_ci_fixes",
        &[Case::WaitLoad],
    );
}

#[test]
fn resume_moves_an_open_pull_request_to_an_eligible_peer_that_maintains_it() {
    with_fake_gh(
        "resume_moves_an_open_pull_request_to_an_eligible_peer_that_maintains_it",
        &[Case::Takeover],
    );
}

#[test]
fn automatic_resume_moves_an_open_pull_request_after_the_hour_wait() {
    with_fake_gh(
        "automatic_resume_moves_an_open_pull_request_after_the_hour_wait",
        &[Case::AutomaticTakeover],
    );
}

#[test]
fn the_boss_merges_a_green_pull_request_when_no_peer_can_take_over() {
    with_fake_gh(
        "the_boss_merges_a_green_pull_request_when_no_peer_can_take_over",
        &[Case::BossMerge],
    );
}

/// Issue #4183: a resumed run's bare `track: #3` names the issue of the tracker its work
/// repository is mapped to, so while main is failing on that issue, its fix still merges.
#[test]
fn a_resumed_plan_tracked_on_the_failing_main_issue_of_its_mapped_repository_merges() {
    with_fake_gh(
        "a_resumed_plan_tracked_on_the_failing_main_issue_of_its_mapped_repository_merges",
        &[Case::BossFixesMain],
    );
}

/// Issue #2454: the merge hold its owner put on a pull request step carries over to the run
/// that resumes automatically after the step's member stops: with CI green, the boss doesn't
/// merge it until the hold is released, and the audit names the earlier plan's run.
#[test]
fn an_automatic_resume_keeps_a_merge_hold_until_it_is_released() {
    with_fake_gh(
        "an_automatic_resume_keeps_a_merge_hold_until_it_is_released",
        &[Case::HeldMerge],
    );
}

/// Issue #2454: a held pull request step stays held in the run its owner's Resume starts: the
/// boss doesn't merge it until the step is resumed.
#[test]
fn a_resumed_run_keeps_a_step_hold_until_the_step_is_resumed() {
    with_fake_gh(
        "a_resumed_run_keeps_a_step_hold_until_the_step_is_resumed",
        &[Case::HeldStep],
    );
}

/// Issue #2454: when a hold of the stopped run can't be carried over, the resumed pull request
/// step holds its merge itself, saying why, until released.
#[test]
fn a_hold_that_cant_be_carried_over_holds_the_resumed_merge_until_released() {
    with_fake_gh(
        "a_hold_that_cant_be_carried_over_holds_the_resumed_merge_until_released",
        &[Case::HeldFallback],
    );
}

/// Issue #2454: a stopped run whose record kept no holds, saved before #2454, holds again in
/// the run its owner's Resume starts the merge hold its audit log says it had, with the same
/// who, from where and since when: the boss doesn't merge it until the hold is released.
#[test]
fn a_run_saved_without_its_holds_keeps_the_merge_hold_its_audit_log_says() {
    with_fake_gh(
        "a_run_saved_without_its_holds_keeps_the_merge_hold_its_audit_log_says",
        &[Case::HeldAudited],
    );
}

/// A paused pull request step makes no review, conflict or CI round, and its boss doesn't
/// merge it, until it is resumed (#1035).
#[test]
fn a_paused_pull_request_step_makes_no_round_and_does_not_merge_until_resumed() {
    with_fake_gh(
        "a_paused_pull_request_step_makes_no_round_and_does_not_merge_until_resumed",
        &[Case::Paused, Case::BossPaused],
    );
}

/// Issue #1309: pausing a pull request step while its conflict round's model runs stops that
/// round, which pushes and posts nothing, and its progress says which round it dropped;
/// resumed, it goes on with a new round, which resolves the conflict and pushes.
#[test]
fn pausing_a_pull_request_step_stops_its_round_and_resume_runs_a_new_one() {
    with_fake_gh(
        "pausing_a_pull_request_step_stops_its_round_and_resume_runs_a_new_one",
        &[Case::PausedRound],
    );
}

/// Issue #1309: moving a pull request step to another peer during its conflict round stops
/// the round on its peer; the peer it moved to takes the pull request over and goes on with a
/// new round, and the step's card, its result and the run record say who moved it, from where
/// and why.
#[test]
fn a_pull_request_step_moved_during_a_round_is_taken_over_where_it_goes() {
    with_fake_gh(
        "a_pull_request_step_moved_during_a_round_is_taken_over_where_it_goes",
        &[Case::MovedRound],
    );
}

/// Issue #1519: a pull request step that took its pull request over from the worker on a
/// first peer, moved to a second peer after the boss restarted, takes the same open pull
/// request over there, though the first peer committed none of its work, and its plan goes
/// on to the merge.
#[test]
fn a_pull_request_step_that_took_its_pull_request_over_moves_on_with_it() {
    with_fake_gh(
        "a_pull_request_step_that_took_its_pull_request_over_moves_on_with_it",
        &[Case::MovedAgain],
    );
}

/// Issue #1519: a move the new peer can't take over is refused with the reason, and asked of
/// the run all the same it stops nothing: the pull request step runs on where it was, and its
/// plan goes on there.
#[test]
fn a_move_the_new_peer_cant_take_over_is_refused_and_the_step_runs_on_where_it_was() {
    with_fake_gh(
        "a_move_the_new_peer_cant_take_over_is_refused_and_the_step_runs_on_where_it_was",
        &[Case::Unmovable],
    );
}

/// Issue #1519: a pull request step that opened its own pull request moves with it once its
/// peer has dropped, while the boss waits for that peer to come back: the new peer takes the
/// same pull request over and the plan goes on, though the dropped peer no longer says which
/// repository its folder is linked to.
#[test]
fn a_pull_request_step_whose_peer_dropped_moves_on_with_its_pull_request() {
    with_fake_gh(
        "a_pull_request_step_whose_peer_dropped_moves_on_with_its_pull_request",
        &[Case::MovedDropped],
    );
}

/// Issue #1670: a squad's pull request step whose conflict round queues for a free slot on the
/// worker, its two slots taken by other tasks, moves to `replacement`, an idle member of the
/// squad, not to `paused`, which the boss paused: the replacement takes the same pull request
/// over and resolves the conflict at once, and the step's card, its result and the run record
/// say why it moved; its timeout holds there.
#[test]
fn a_round_queued_on_a_full_member_moves_to_an_idle_member_which_follows_the_pull_request() {
    with_fake_gh(
        "a_round_queued_on_a_full_member_moves_to_an_idle_member_which_follows_the_pull_request",
        &[Case::QueuedRound],
    );
}

#[test]
fn the_boss_waits_for_checks_to_start_on_a_clean_pull_request_when_no_peer_can_take_over() {
    with_fake_gh(
        "the_boss_waits_for_checks_to_start_on_a_clean_pull_request_when_no_peer_can_take_over",
        &[Case::BossNoChecks],
    );
}

/// Issue #1367: the boss watching a pull request without a peer reads the head's check
/// suites as the step does, and says CI didn't start on a head whose GitHub Actions run ended
/// in startup_failure, even when GitHub doesn't say which workflow's run it was, and that no
/// peer holds the branch to start it again; it merges once CI ran.
#[test]
fn the_boss_says_ci_did_not_start_on_a_pull_request_no_peer_holds() {
    with_fake_gh(
        "the_boss_says_ci_did_not_start_on_a_pull_request_no_peer_holds",
        &[Case::BossCiNotStarted],
    );
}

#[test]
fn the_boss_waits_when_a_pull_request_needs_maintenance_and_no_peer_can_take_over() {
    with_fake_gh(
        "the_boss_waits_when_a_pull_request_needs_maintenance_and_no_peer_can_take_over",
        &[
            Case::BossConflicts,
            Case::BossFailedChecks,
            Case::BossOpenThread,
        ],
    );
}

#[test]
fn with_owner_merges_the_boss_only_reports_an_unattended_pull_request_ready() {
    with_fake_gh(
        "with_owner_merges_the_boss_only_reports_an_unattended_pull_request_ready",
        &[Case::BossOwner],
    );
}

#[test]
fn a_takeover_peer_does_not_adopt_a_pull_request_without_the_signed_commit() {
    with_fake_gh(
        "a_takeover_peer_does_not_adopt_a_pull_request_without_the_signed_commit",
        &[Case::TakeoverRewritten],
    );
}

#[test]
fn the_boss_does_not_keep_a_pull_request_receipt_for_a_different_repository() {
    with_fake_gh(
        "the_boss_does_not_keep_a_pull_request_receipt_for_a_different_repository",
        &[Case::WrongReportedRepo],
    );
}

#[test]
fn a_saved_pull_request_outside_the_folder_repository_is_neither_moved_nor_watched() {
    with_fake_gh(
        "a_saved_pull_request_outside_the_folder_repository_is_neither_moved_nor_watched",
        &[Case::WrongSavedRepo],
    );
}

#[test]
fn a_receipt_without_a_repository_waits_for_the_original_signer_or_a_person() {
    with_fake_gh(
        "a_receipt_without_a_repository_waits_for_the_original_signer_or_a_person",
        &[Case::LegacyReceipt],
    );
}

fn edit_receipt(profile: &Profile, edit: impl FnOnce(&mut Value)) {
    let mut receipts = fs::read_dir(profile.pull_retries_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"));
    let path = receipts.next().expect("the boss did not keep a receipt");
    assert!(receipts.next().is_none());
    let mut receipt: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        receipt["work"]["repo"],
        json!({"host": "github.com", "slug": "acme/app"})
    );
    edit(&mut receipt);
    fs::write(path, receipt.to_string()).unwrap();
}

fn change_pull_url_to_other_repo(url: &mut Value) {
    *url = json!(url.as_str().unwrap().replace("acme/app", OTHER_REPO));
}

struct StoppedPull<'a> {
    gh: &'a Path,
    case: Case,
    origin: &'a Path,
    other_clone: &'a Path,
    initial: &'a str,
    signed: &'a str,
    check: &'a str,
    profile: &'a Profile,
    boss: &'a Agent,
}

impl StoppedPull<'_> {
    /// The plan whose `ship` step opens pull request #7 on the worker from `make`'s signed
    /// work (`record`, `patch`), with `make` and its sign-off done, and fake GitHub ready to
    /// open it: the plan's text, the plan, and the run's context.
    fn opening_plan(&self, record: Evidence, patch: Option<String>) -> (String, Plan, RunContext) {
        let ship = "ship after ok pr @worker:app comments=off reviewers=none";
        self.opening_plan_with(record, patch, ship)
    }

    /// [`Self::opening_plan`], with `ship` the line of its pull request step.
    fn opening_plan_with(
        &self,
        record: Evidence,
        patch: Option<String>,
        ship: &str,
    ) -> (String, Plan, RunContext) {
        let mut opened = pull_reply("OPEN", "UNKNOWN", self.initial, self.signed);
        if self.case == Case::WrongReportedRepo {
            change_pull_url_to_other_repo(
                &mut opened["data"]["repository"]["pullRequests"]["nodes"][0]["url"],
            );
        }
        let mut unopened = opened.clone();
        unopened["data"]["repository"]["pullRequests"]["nodes"] = json!([]);
        fs::write(self.gh.join("opened.json"), opened.to_string()).unwrap();
        fs::write(self.gh.join("answer.json"), unopened.to_string()).unwrap();
        let url = opened["data"]["repository"]["pullRequests"]["nodes"][0]["url"]
            .as_str()
            .unwrap();
        fs::write(self.gh.join("create-url.txt"), url).unwrap();
        fs::write(self.gh.join("created-branches.txt"), "").unwrap();
        fs::write(self.gh.join("merge-calls.txt"), "").unwrap();

        let track = if self.case == Case::BossFixesMain {
            "track: #3"
        } else {
            "track: off"
        };
        let text = [
            track,
            "claim: checked The signed work passes its checks",
            "make @worker:app verify=both-intents claim=checked Signed work",
            "ok after make approve @me Sign off on the work",
            ship,
        ]
        .join(&char::from(10).to_string());
        let plan = Plan::parse(&text).unwrap();
        let mut ctx = RunContext {
            run_id: Some(RUN.into()),
            owner_profile: Some(self.profile.clone()),
            ..RunContext::default()
        };
        ctx.resume.finished.insert(
            "make".into(),
            StepState::Done {
                peer: "worker".into(),
                output: "Signed work".into(),
                evidence: Some(record),
                verified: true,
                patch,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            },
        );
        let mut approval = Evidence::new(
            EvidenceKind::Approval,
            "boss",
            self.boss.id(),
            self.boss.id(),
            2,
        );
        approval.approved = Some(true);
        let output = "Approved by boss: Ship it";
        ctx.resume.finished.insert(
            "ok".into(),
            StepState::Done {
                peer: "you".into(),
                output: output.into(),
                evidence: Some(approval.sign(output, &self.profile.identity().unwrap())),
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
        (text, plan, ctx)
    }

    async fn save_after_opening(
        &self,
        worker: &Agent,
        record: Evidence,
        patch: Option<String>,
    ) -> RunRecord {
        let (text, plan, ctx) = self.opening_plan(record, patch);
        let started = unix_now();
        let (opened, observed) = tokio::sync::oneshot::channel();
        let mut opened = Some(opened);
        let (boss, running_plan) = (self.boss.clone(), plan.clone());
        let first = tokio::spawn(async move {
            run_plan_with(
                &boss,
                &SquadStore::default(),
                &running_plan,
                &ctx,
                |step, state| {
                    if step == "ship"
                        && let StepState::Running {
                            peer,
                            progress: Some(progress),
                        } = state
                        && peer == "worker"
                        && progress.pull.as_ref().is_some_and(|pull| pull.number == 7)
                        && let Some(opened) = opened.take()
                    {
                        opened.send(()).unwrap();
                    }
                },
            )
            .await
        });
        timeout(wait(), observed)
            .await
            .expect("the worker didn't report the open PR")
            .unwrap();
        assert_eq!(self.open_count(), 1);
        worker.shutdown().await;
        let stopped = timeout(wait(), first).await.unwrap().unwrap();
        assert!(
            matches!(
                &stopped["ship"],
                StepState::Failed {
                    machine_stop: Some(_),
                    judged: _,
                    peer: _,
                    error: _,
                    evidence: _,
                    verified: _,
                    model: _,
                    note: _
                }
            ),
            "{stopped:?}"
        );
        wait_for(self.case, "the worker to go offline", || {
            self.boss.peers().is_empty()
        })
        .await;
        let mut run = RunRecord::new(
            "boss",
            &self.boss.id().to_string(),
            &text,
            &plan,
            &stopped,
            started,
        );
        run.id = RUN.into();
        run.peer_ids = proofkin::runs::peer_ids(self.boss);
        run.save(&self.profile.runs_dir()).unwrap();
        run
    }

    /// Main of acme/app is failing (#3), as the boss's last look found it; acme/app's runs are
    /// tracked in its own issues, others' in acme/tracking.
    fn fail_main(&self) {
        let app = json!({"host": "github.com", "slug": "acme/app", "tracker": {"kind": "own"}});
        for (path, text) in [
            (
                self.profile.tracker_path(),
                json!({"host": "github.com", "repo": "acme/tracking"}),
            ),
            (
                self.profile.dir.join(proofkin::tracker::TRACKERS_FILE),
                json!({"repos": [app]}),
            ),
            (
                proofkin::fix_main::State::path(self.profile),
                json!({"repos": {"acme/app": {"issues": {"3": {
                    "title": "CI is failing on main",
                    "url": "https://github.com/acme/app/issues/3",
                    "taken_ms": 1,
                    "source": {"by": "workflow", "run": 100},
                    "open": true,
                    "verdict": "real",
                }}}}}),
            ),
        ] {
            fs::write(path, text.to_string()).unwrap();
        }
        // The worker is gone, so its folder's repository is the one the boss knows it by.
        RepoStore {
            repos: vec![Repo {
                name: "app".into(),
                slug: "acme/app".into(),
                host: "github.com".into(),
                path: self.other_clone.to_owned(),
                branch: "main".into(),
            }],
        }
        .save(&self.profile.repos_path())
        .unwrap();
    }

    fn open_count(&self) -> usize {
        created_branches(self.gh).len()
    }

    fn merge_calls(&self) -> String {
        fs::read_to_string(self.gh.join("merge-calls.txt"))
            .unwrap()
            .trim()
            .to_owned()
    }

    fn green(&self, base: &str, head: &str) -> Value {
        let mut answer = pull_reply("OPEN", "MERGEABLE", base, head);
        let pr = &mut answer["data"]["repository"]["pullRequest"];
        pr["isDraft"] = json!(false);
        pr["mergeStateStatus"] = json!("CLEAN");
        pr["commits"] = json!({"nodes": [{"commit": {
            "oid": head,
            "statusCheckRollup": {"state": "SUCCESS", "contexts": {
                "nodes": [{"name": CHECK, "status": "COMPLETED", "conclusion": "SUCCESS", "isRequired": true}],
                "pageInfo": {"hasNextPage": false}
            }}
        }}]});
        let mut merged = answer.clone();
        let pr = &mut merged["data"]["repository"]["pullRequest"];
        pr["state"] = json!("MERGED");
        pr["mergedBy"] = json!({"login": "boss-gh"});
        fs::write(self.gh.join("merged.json"), merged.to_string()).unwrap();
        answer
    }

    /// A peer, `replacement`, whose folder `folder` is a clone of the repository linked to
    /// `slug`, that can take over the worker's pull request.
    async fn replacement(
        &self,
        key: SecretKey,
        worker: &Agent,
        slug: &str,
        folder: &str,
    ) -> (Agent, Arc<FastPulls>) {
        self.named_replacement("replacement", key, worker, slug, folder, self.other_clone)
            .await
    }

    /// A replacement (see [`StoppedPull::replacement`]) named `name`, its folder the clone
    /// at `clone`.
    async fn named_replacement(
        &self,
        name: &str,
        key: SecretKey,
        worker: &Agent,
        slug: &str,
        folder: &str,
        clone: &Path,
    ) -> (Agent, Arc<FastPulls>) {
        let mut profile = Profile::open_in(self.profile.dir.parent().unwrap(), name).unwrap();
        profile.config.github = Some(GithubAuth::Gh {
            user: name.into(),
            host: "github.com".into(),
        });
        profile.save().unwrap();
        let mut config = AgentConfig::new(name, key);
        config.network = Network::Local;
        config.repos_path = Some(profile.repos_path());
        config.worktrees_dir = profile.worktrees_dir();
        let share = config
            .shares
            .add_with(
                folder,
                clone,
                Access::Full,
                [(CHECK.to_owned(), self.check.to_owned())].into(),
                true,
            )
            .unwrap();
        RepoStore {
            repos: vec![Repo {
                name: share.name.clone(),
                slug: slug.into(),
                host: "github.com".into(),
                path: share.path.clone(),
                branch: "main".into(),
            }],
        }
        .save(&profile.repos_path())
        .unwrap();
        let pulls = Arc::new(FastPulls {
            inner: ProfilePulls::new(profile),
            case: self.case,
            polled: AtomicUsize::new(0),
            commented: AtomicUsize::new(0),
        });
        config.pulls = Some(pulls.clone());
        config.executor = Some(Arc::new(Resolver {
            case: if matches!(
                self.case,
                Case::Takeover | Case::MovedRound | Case::QueuedRound
            ) {
                Case::Resolved
            } else {
                self.case
            },
            gh: self.gh.to_owned(),
            calls: AtomicUsize::new(0),
            finish_ci: Notify::new(),
            main: None,
        }));
        // A takeover doesn't need this folder owner's permission to open a PR.
        config.shares.set_pull_requests(folder, true, true).unwrap();
        let mut allowed = worker.trusted().get(&self.boss.id()).unwrap().clone();
        allowed.shares = vec![folder.into()];
        config.trust.allow(allowed);
        // Boxed: an agent's future is large, and in a debug build each async function's stack
        // frame holds copies of the futures it awaits, up the whole chain of them (#1532).
        let (peer, _events) = Box::pin(Agent::bind(config)).await.unwrap();
        self.boss.connect(peer.addr()).await.unwrap();
        wait_for(self.case, "the replacement to advertise its folder", || {
            self.boss.peers().iter().any(|peer| {
                peer.name == name && peer.shares.iter().any(|s| s.repo.as_deref() == Some(slug))
            })
        })
        .await;
        (peer, pulls)
    }

    async fn automatic(&self, run: &RunRecord) -> ReadyResume {
        let (ready, mut launched) = tokio::sync::mpsc::unbounded_channel();
        let retrier = Retrier::new(
            self.boss.clone(),
            self.profile.clone(),
            move |_, resume| {
                ready
                    .send(resume)
                    .map_err(|_| anyhow::anyhow!("no receiver for the resume"))
            },
            |why| panic!("the boss gave up: {why}"),
        );
        // Fast-forward the retry timer without advancing the live peers' QUIC timers.
        let run = run.clone();
        tokio::task::spawn_blocking(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .unwrap()
                .block_on(async {
                    retrier.saved(&run);
                    tokio::task::yield_now().await;
                    tokio::time::advance(Duration::from_secs(3599)).await;
                    tokio::task::yield_now().await;
                    assert!(
                        launched.try_recv().is_err(),
                        "didn't give the worker its full hour"
                    );
                    tokio::time::advance(Duration::from_secs(1)).await;
                    timeout(Duration::from_secs(3), launched.recv())
                        .await
                        .expect("automatic resume didn't launch after an hour")
                        .expect("the retrier dropped the launch channel")
                })
        })
        .await
        .unwrap()
    }

    async fn check_unverified_receipt(&self, worker: &Agent, key: SecretKey, stopped: &RunRecord) {
        let legacy = self.case == Case::LegacyReceipt;
        edit_receipt(self.profile, |receipt| {
            if legacy {
                receipt["work"].as_object_mut().unwrap().remove("repo");
            } else {
                change_pull_url_to_other_repo(&mut receipt["pull"]["url"]);
            }
        });
        let (slug, blocker, waiting) = if legacy {
            (
                "acme/app",
                "the receipt doesn't record the step folder's linked repository",
                "waiting for worker, the original signer, or a person",
            )
        } else {
            (
                OTHER_REPO,
                "the recorded pull request isn't in the step folder's linked repository",
                "waiting for a person",
            )
        };
        let (replacement, _) = self.replacement(key, worker, slug, "checkout").await;
        fs::write(
            self.gh.join("answer.json"),
            self.green(self.initial, self.signed).to_string(),
        )
        .unwrap();
        fs::write(self.gh.join("calls.jsonl"), "").unwrap();

        let ask = Ask::default();
        let prepared =
            resume::prepare_profile(self.profile, RUN, &self.boss.id().to_string(), &ask).unwrap();
        let (peers, skills) = (self.boss.peers(), self.profile.skills());
        let preview = prepared.preview(&peers, &SquadStore::default(), None, &skills, |_| {
            Vec::new()
        });
        let ship = &preview["failed"][0];
        assert_eq!(ship["step"], "ship");
        assert_eq!(ship["pull_request"], 7);
        assert_eq!(ship["places"], json!([]));
        assert!(
            ship["pull_request_wait"]
                .as_str()
                .unwrap()
                .contains(blocker)
        );
        let moved =
            Ask::of_cli(&[], &["ship=@replacement:checkout".into()], &[], &[], None).unwrap();
        let error = resume::start(self.boss, self.profile, RUN, &moved)
            .err()
            .expect("an unverified pull request must not move to a new peer");
        assert!(error.to_string().contains(blocker), "{error:#}");

        let ready = if legacy {
            self.automatic(stopped).await
        } else {
            resume::start(self.boss, self.profile, RUN, &ask).unwrap()
        };
        assert!(ready.resumed.moved.is_empty());
        let cancel = RunCancellation::default();
        let (boss, cancellation) = (self.boss.clone(), cancel.clone());
        let (progress, mut updates) = mpsc::unbounded_channel();
        let resumed = tokio::spawn(async move {
            ready
                .run_cancellable(&boss, cancellation, |step, state| {
                    if step == "ship" {
                        if let StepState::Running { peer, progress: _ } = state {
                            panic!("{peer} started following the unverified pull request");
                        }
                        if let StepState::WaitingForPeer { progress: said } = state {
                            let _ = progress.send(said.text.clone());
                        }
                    }
                })
                .await
                .expect("its saved work checks out")
        });
        let message = timeout(wait(), updates.recv()).await.unwrap().unwrap();
        assert!(
            message.contains(blocker) && message.contains(waiting),
            "{message}"
        );
        assert!(!resumed.is_finished());
        cancel.request("boss");
        timeout(wait(), resumed).await.unwrap().unwrap();
        assert_eq!(self.open_count(), 1);
        assert!(
            fs::read_to_string(self.gh.join("calls.jsonl"))
                .unwrap()
                .is_empty()
        );
        assert!(self.merge_calls().is_empty());
        replacement.shutdown().await;
    }

    /// Issue #1309: the plan's owner moves the pull request step to `replacement` while its
    /// conflict round's model runs on the worker. The worker's round stops; the replacement
    /// takes the pull request over and goes on with a new round, which resolves the conflict
    /// and pushes. The step's card while it runs there, its result and the run record say
    /// who moved it, from where and why.
    async fn move_during_round(
        &self,
        worker: Agent,
        record: Evidence,
        patch: Option<String>,
        key: SecretKey,
    ) {
        let (text, plan, ctx) = self.opening_plan(record, patch);
        let (replacement, _) = self.replacement(key, &worker, "acme/app", "app").await;
        let moves = ctx.moves.clone();
        let started = unix_now();
        let (said, mut cards) = mpsc::unbounded_channel();
        let (boss, running_plan) = (self.boss.clone(), plan.clone());
        let run = tokio::spawn(async move {
            run_plan_with(
                &boss,
                &SquadStore::default(),
                &running_plan,
                &ctx,
                |step, state| {
                    if step == "ship"
                        && let StepState::Running {
                            peer,
                            progress: Some(progress),
                        } = state
                    {
                        let pull = progress.pull.as_ref().map(|pull| pull.number);
                        let _ = said.send((peer.clone(), progress.text.clone(), pull));
                    }
                },
            )
            .await
        });
        // The worker opens the pull request, then GitHub reports a conflict with main.
        timeout(wait(), async {
            loop {
                let (peer, _, pull) = cards.recv().await.expect("the step ended");
                if peer == "worker" && pull == Some(7) {
                    break;
                }
            }
        })
        .await
        .expect("the worker didn't report the open pull request");
        commit(
            self.other_clone,
            "README.md",
            &readme_with("theirs", "last"),
            "New base",
        );
        git(self.other_clone, &["push", "-q", "origin", "main"]);
        let base = git(self.other_clone, &["rev-parse", "HEAD"]);
        reply(self.gh, "OPEN", "CONFLICTING", &base, self.signed);
        wait_for(self.case, "the worker's conflict round to start", || {
            ROUND_STARTED.load(Ordering::SeqCst)
        })
        .await;

        let why = "worker is overloaded";
        let ask = MoveAsk {
            by: "you".into(),
            why: Some(why.into()),
        };
        assert!(moves.move_step_for("ship", Target::Peer("replacement".into()), ask));
        wait_for(self.case, "the worker's round to stop", || {
            ROUND_DROPPED.load(Ordering::SeqCst)
        })
        .await;
        let moved = format!("moved by you from worker: {why}");
        timeout(wait(), async {
            loop {
                let (peer, text, _) = cards.recv().await.expect("the step ended");
                if peer == "replacement" && text.contains(&moved) {
                    break;
                }
            }
        })
        .await
        .expect("the step's card didn't say who moved it to the replacement");
        wait_for(self.case, "the replacement to push the merge", || {
            bare_git(self.origin, &["rev-parse", BRANCH]) != self.signed
        })
        .await;
        let head = bare_git(self.origin, &["rev-parse", BRANCH]);
        assert_eq!(
            bare_git(self.origin, &["show", "-s", "--format=%P", &head]),
            format!("{} {base}", self.signed)
        );
        assert_eq!(self.open_count(), 1, "the pull request was opened once");

        reply(self.gh, "MERGED", "MERGEABLE", &base, &head);
        let states = timeout(wait(), run).await.unwrap().unwrap();
        let StepState::Done {
            peer, output, note, ..
        } = &states["ship"]
        else {
            panic!("ship didn't finish: {:?}", states["ship"]);
        };
        assert_eq!(peer, "replacement");
        assert!(
            output.contains("took over the pull request from worker: moved by you: worker is"),
            "{output}"
        );
        assert!(
            note.as_deref().unwrap_or_default().contains(&moved),
            "{note:?}"
        );
        // The run record names the move.
        let record = RunRecord::new(
            "boss",
            &self.boss.id().to_string(),
            &text,
            &plan,
            &states,
            started,
        );
        let ship = record.steps.iter().find(|r| r.step.id == "ship").unwrap();
        assert!(
            ship.state.note().unwrap_or_default().contains(&moved),
            "{:?}",
            ship.state
        );
        replacement.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #1519: the plan's owner moved the pull request step from the worker, which had
    /// opened pull request #7, to `replacement`, which took it over, and then the boss
    /// restarted: its run goes on from what it kept, taking up again the task that asked
    /// `replacement` to follow the pull request. Moved again, to `replacement2`, the step
    /// takes the same pull request over there, though `replacement` committed none of its
    /// work, and once it merges the plan ends with the step done there.
    async fn move_again(
        &self,
        worker: Agent,
        record: Evidence,
        patch: Option<String>,
        keys: (SecretKey, SecretKey),
    ) {
        let (_, plan, mut ctx) = self.opening_plan(record.clone(), patch);
        // GitHub has the worker's pull request open.
        reply(self.gh, "OPEN", "UNKNOWN", self.initial, self.signed);
        let (first, second) = keys;
        let (replacement, _) = self
            .named_replacement(
                "replacement",
                first,
                &worker,
                "acme/app",
                "app",
                self.other_clone,
            )
            .await;
        // replacement2 has a clone of its own.
        let own = self.other_clone.with_file_name("seed2");
        git(
            self.other_clone.parent().unwrap(),
            &[
                "clone",
                "-q",
                self.origin.to_str().unwrap(),
                own.to_str().unwrap(),
            ],
        );
        git(&own, &["config", "core.autocrlf", "false"]);
        let (replacement2, _) = self
            .named_replacement("replacement2", second, &worker, "acme/app", "app", &own)
            .await;
        // What the run kept before the restart: where its owner moved the step, and the task
        // that asked replacement to follow the worker's pull request.
        let mut task = LlmTask::new(
            Provider::Copilot,
            format!("Follow open pull request #7 from {BRANCH}"),
        )
        .in_share("app");
        task.pull_request = Some(Box::new(PullRequestAsk {
            branch: BRANCH.into(),
            commit: self.signed.into(),
            title: "Signed work".into(),
            signoffs: Vec::new(),
            reviewers: Vec::new(),
            update_off: false,
            comments_off: true,
            ci_off: false,
            ci_cancel_off: false,
            draft: false,
            labels: Vec::new(),
            retry_profile: None,
            takeover: Some(Box::new(PullTakeover {
                pull: PullRef {
                    number: 7,
                    url: "https://github.com/acme/app/pull/7".into(),
                },
                signed: record,
                from: "worker".into(),
                why: "moved by you".into(),
                round: None,
                workers: Vec::new(),
            })),
            boss_merges: true,
            people: Default::default(),
            requester_github: None,
            copilot_review: false,
            work_item: None,
            supersedes: Vec::new(),
            lessons: None,
            description: None,
        }));
        ctx.moves = RunMoves::new([("ship".to_owned(), Target::Peer("replacement".into()))].into());
        ctx.resume.sent.insert(
            "ship".into(),
            SentStep {
                peer: "replacement".into(),
                peer_id: Some(replacement.id().to_string()),
                task_id: self.boss.new_task_id(),
                pr_note: None,
                skipped: Vec::new(),
                merge_attempts: Default::default(),
                reviewed_declines: Default::default(),
                work: SentWork::Task {
                    task: Box::new(task),
                    origin: Some(Origin {
                        run: Some(RUN.into()),
                        plan: None,
                        step: Some("ship".into()),
                        task: None,
                        repair: None,
                    }),
                    handoff: None,
                },
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            },
        );
        let moves = ctx.moves.clone();
        let (said, mut cards) = mpsc::unbounded_channel();
        let (boss, running_plan) = (self.boss.clone(), plan.clone());
        let run = tokio::spawn(async move {
            run_plan_with(
                &boss,
                &SquadStore::default(),
                &running_plan,
                &ctx,
                |step, state| {
                    if step == "ship"
                        && let StepState::Running {
                            peer,
                            progress: Some(progress),
                        } = state
                    {
                        let _ = said.send((peer.clone(), progress.text.clone()));
                    }
                },
            )
            .await
        });
        // It follows the pull request on replacement again, as before the restart.
        timeout(wait(), async {
            loop {
                let (peer, text) = cards.recv().await.expect("the step ended");
                if peer == "replacement" && text.contains("took over the pull request from worker")
                {
                    break;
                }
            }
        })
        .await
        .expect("replacement didn't follow the pull request again");
        assert_eq!(moves.pull_refusal("ship"), None);

        let why = "replacement must go away";
        let ask = MoveAsk {
            by: "you".into(),
            why: Some(why.into()),
        };
        assert!(moves.move_step_for("ship", Target::Peer("replacement2".into()), ask));
        let took = format!("took over the pull request from replacement: moved by you: {why}");
        let followed = timeout(wait(), async {
            while let Some((peer, text)) = cards.recv().await {
                if peer == "replacement2" && text.contains(&took) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("the step didn't take the pull request over on replacement2");
        if !followed {
            let states = timeout(wait(), run).await.unwrap().unwrap();
            panic!(
                "ship didn't go on with pull request #7 on replacement2: {:?}",
                states["ship"]
            );
        }

        reply(self.gh, "MERGED", "MERGEABLE", self.initial, self.signed);
        let states = timeout(wait(), run).await.unwrap().unwrap();
        let StepState::Done {
            peer, output, note, ..
        } = &states["ship"]
        else {
            panic!("ship didn't finish: {:?}", states["ship"]);
        };
        assert_eq!(peer, "replacement2");
        assert!(output.contains("Pull request #7 was merged"), "{output}");
        assert!(output.contains(&took), "{output}");
        let moved = format!("moved by you from replacement: {why}");
        assert!(
            note.as_deref().unwrap_or_default().contains(&moved),
            "{note:?}"
        );
        assert_eq!(self.open_count(), 0, "no peer opened a pull request again");
        replacement2.shutdown().await;
        replacement.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #1519: the plan's owner asks to move the pull request step, which follows pull
    /// request #7 on the worker, to `replacement`, whose folder is linked to another
    /// repository and can't take it over. Move to… refuses it with the reason; asked of the
    /// run all the same, the move stops nothing: the step runs on where it was, and once the
    /// pull request merges its plan ends with it done on the worker.
    async fn unmovable(
        &self,
        worker: Agent,
        record: Evidence,
        patch: Option<String>,
        key: SecretKey,
    ) {
        let (_, plan, ctx) = self.opening_plan(record, patch);
        let (replacement, pulls) = self.replacement(key, &worker, OTHER_REPO, "app").await;
        let moves = ctx.moves.clone();
        let (said, mut cards) = mpsc::unbounded_channel();
        let (boss, running_plan) = (self.boss.clone(), plan.clone());
        let run = tokio::spawn(async move {
            run_plan_with(
                &boss,
                &SquadStore::default(),
                &running_plan,
                &ctx,
                |step, state| {
                    if step == "ship"
                        && let StepState::Running {
                            peer,
                            progress: Some(progress),
                        } = state
                    {
                        let pull = progress.pull.as_ref().map(|pull| pull.number);
                        let _ = said.send((peer.clone(), pull));
                    }
                },
            )
            .await
        });
        timeout(wait(), async {
            loop {
                let (peer, pull) = cards.recv().await.expect("the step ended");
                if peer == "worker" && pull == Some(7) {
                    break;
                }
            }
        })
        .await
        .expect("the worker didn't report the open pull request");
        let ship = plan.steps.iter().find(|step| step.id == "ship").unwrap();
        let to = Target::Peer("replacement".into());
        let pull = PullRef {
            number: 7,
            url: "https://github.com/acme/app/pull/7".into(),
        };
        let peers = self.boss.peers();
        assert_eq!(
            move_refusal(
                &plan,
                ship,
                &to,
                &peers,
                &SquadStore::default(),
                Some(&pull)
            )
            .as_deref(),
            Some("folder 'app' on replacement isn't linked to the repository of pull request #7")
        );
        assert_eq!(
            moves.pull_refusal("ship"),
            None,
            "a peer could take it over"
        );

        // Asked of its run all the same, the move stops nothing.
        let ask = MoveAsk {
            by: "you".into(),
            why: None,
        };
        assert!(moves.move_step_for("ship", to, ask));
        wait_for(self.case, "the run to keep the step on the worker", || {
            moves.now().get("ship") == Some(&Target::Peer("worker".into()))
        })
        .await;
        reply(self.gh, "MERGED", "MERGEABLE", self.initial, self.signed);
        let states = timeout(wait(), run).await.unwrap().unwrap();
        let StepState::Done { peer, output, .. } = &states["ship"] else {
            panic!("ship didn't finish on the worker: {:?}", states["ship"]);
        };
        assert_eq!(peer, "worker");
        assert!(output.contains("Pull request #7 was merged"), "{output}");
        assert!(!output.contains("took over"), "{output}");
        assert_eq!(
            pulls.polled.load(Ordering::SeqCst),
            0,
            "the replacement never followed it"
        );
        assert_eq!(self.open_count(), 1);
        replacement.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #1519: the worker, which opened pull request #7 and follows it, drops; the boss
    /// waits for it to come back, the step still on it, and the plan's owner moves the step to
    /// `replacement`. The boss worked out the takeover while the worker was connected, so the
    /// replacement takes the pull request over though the worker no longer says which
    /// repository its folder is linked to, and once it merges the plan ends with the step done
    /// there.
    async fn move_from_dropped(
        &self,
        worker: Agent,
        record: Evidence,
        patch: Option<String>,
        key: SecretKey,
    ) {
        let (_, plan, ctx) = self.opening_plan(record, patch);
        let (replacement, _) = self.replacement(key, &worker, "acme/app", "app").await;
        let moves = ctx.moves.clone();
        let (said, mut cards) = mpsc::unbounded_channel();
        let (boss, running_plan) = (self.boss.clone(), plan.clone());
        let run = tokio::spawn(async move {
            run_plan_with(
                &boss,
                &SquadStore::default(),
                &running_plan,
                &ctx,
                |step, state| {
                    if step == "ship"
                        && let StepState::Running {
                            peer,
                            progress: Some(progress),
                        } = state
                    {
                        let pull = progress.pull.as_ref().map(|pull| pull.number);
                        let _ = said.send((peer.clone(), progress.text.clone(), pull));
                    }
                },
            )
            .await
        });
        timeout(wait(), async {
            loop {
                let (peer, _, pull) = cards.recv().await.expect("the step ended");
                if peer == "worker" && pull == Some(7) {
                    break;
                }
            }
        })
        .await
        .expect("the worker didn't report the open pull request");

        // The worker drops: the boss waits for it to come back, the step still on it, and no
        // longer hears which repository its folder is linked to.
        assert!(self.boss.disconnect(worker.id()));
        wait_for(self.case, "the worker to drop", || {
            !self.boss.peers().iter().any(|peer| peer.name == "worker")
        })
        .await;
        timeout(wait(), async {
            loop {
                let (peer, text, _) = cards.recv().await.expect("the step ended");
                if peer == "worker" && text.contains("lost the connection to worker") {
                    break;
                }
            }
        })
        .await
        .expect("the boss didn't wait for the worker to come back");
        assert_eq!(moves.pull_refusal("ship"), None, "Move to… moves it");

        let why = "worker dropped";
        let ask = MoveAsk {
            by: "you".into(),
            why: Some(why.into()),
        };
        assert!(moves.move_step_for("ship", Target::Peer("replacement".into()), ask));
        let took = format!("took over the pull request from worker: moved by you: {why}");
        let followed = timeout(wait(), async {
            while let Some((peer, text, _)) = cards.recv().await {
                if peer == "replacement" && text.contains(&took) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("the step didn't take the pull request over on the replacement");
        if !followed {
            let states = timeout(wait(), run).await.unwrap().unwrap();
            panic!(
                "ship didn't go on with pull request #7 on the replacement: {:?}",
                states["ship"]
            );
        }

        reply(self.gh, "MERGED", "MERGEABLE", self.initial, self.signed);
        let states = timeout(wait(), run).await.unwrap().unwrap();
        let StepState::Done {
            peer, output, note, ..
        } = &states["ship"]
        else {
            panic!("ship didn't finish: {:?}", states["ship"]);
        };
        assert_eq!(peer, "replacement");
        assert!(output.contains("Pull request #7 was merged"), "{output}");
        assert!(output.contains(&took), "{output}");
        let moved = format!("moved by you from worker: {why}");
        assert!(
            note.as_deref().unwrap_or_default().contains(&moved),
            "{note:?}"
        );
        assert_eq!(self.open_count(), 1, "the pull request was opened once");
        replacement.shutdown().await;
        worker.shutdown().await;
    }

    /// Issue #1670: the plan's pull request step on #devboxes (the worker, `paused` and
    /// `replacement`) follows pull request #7 on the worker, which holds its branch. Two other
    /// tasks take the worker's two task slots, and GitHub reports a conflict with main: the
    /// worker's conflict round queues for a free slot, its card naming the round. The boss moves
    /// the step to `replacement`, the member that can start the round now (`paused`, first by
    /// name, is paused by the boss), as Move to… would: the worker drops its queued round, and
    /// the replacement takes the same pull request over and resolves the conflict at once. The
    /// step's card, its result and the run record say why it moved, and its 1 h timeout holds
    /// on the replacement.
    async fn move_queued_round(
        &self,
        worker: Agent,
        record: Evidence,
        patch: Option<String>,
        keys: (SecretKey, SecretKey),
    ) {
        let ship = "ship after ok pr #devboxes:app comments=off reviewers=none timeout=1h";
        let (text, plan, ctx) = self.opening_plan_with(record, patch, ship);
        let (first, second) = keys;
        let (replacement, _) = self.replacement(first, &worker, "acme/app", "app").await;
        // `paused` has a clone of its own.
        let own = self.other_clone.with_file_name("seed2");
        git(
            self.other_clone.parent().unwrap(),
            &[
                "clone",
                "-q",
                self.origin.to_str().unwrap(),
                own.to_str().unwrap(),
            ],
        );
        git(&own, &["config", "core.autocrlf", "false"]);
        let (paused, _) = self
            .named_replacement("paused", second, &worker, "acme/app", "app", &own)
            .await;
        let mut squads = SquadStore::default();
        let members = ["worker", "paused", "replacement"]
            .map(String::from)
            .to_vec();
        squads.set("devboxes", members).unwrap();
        let started = unix_now();
        let (said, mut cards) = mpsc::unbounded_channel();
        let (boss, running_plan) = (self.boss.clone(), plan.clone());
        let run = tokio::spawn(async move {
            run_plan_with(&boss, &squads, &running_plan, &ctx, |step, state| {
                if step == "ship"
                    && let StepState::Running {
                        peer,
                        progress: Some(progress),
                    } = state
                {
                    let pull = progress.pull.as_ref().map(|pull| pull.number);
                    let limit = progress.timeout.as_ref().map(|used| used.timeout_secs);
                    let _ = said.send((peer.clone(), progress.text.clone(), pull, limit));
                }
            })
            .await
        });
        // The worker, which holds the branch, opens the pull request and follows it.
        timeout(wait(), async {
            loop {
                let (peer, _, pull, _) = cards.recv().await.expect("the step ended");
                if peer == "worker" && pull == Some(7) {
                    break;
                }
            }
        })
        .await
        .expect("the worker didn't report the open pull request");
        // Two other tasks take the worker's two task slots.
        let hold = || LlmTask::new(Provider::Copilot, HOLD_SLOT).in_share("app");
        let held: Vec<_> = (0..2)
            .map(|_| self.boss.send_task(worker.id(), hold(), None).unwrap())
            .collect();
        let load = |name: &str| {
            let peers = self.boss.peers();
            peers.into_iter().find(|peer| peer.name == name)?.load
        };
        wait_for(self.case, "the worker's slots to fill", || {
            load("worker").is_some_and(|load| load.running == 2)
        })
        .await;
        wait_for(self.case, "the replacement to say how busy it is", || {
            load("replacement").is_some()
        })
        .await;

        // GitHub reports a conflict with main: the worker's conflict round queues for a slot.
        commit(
            self.other_clone,
            "README.md",
            &readme_with("theirs", "last"),
            "New base",
        );
        git(self.other_clone, &["push", "-q", "origin", "main"]);
        let base = git(self.other_clone, &["rev-parse", "HEAD"]);
        reply(self.gh, "OPEN", "CONFLICTING", &base, self.signed);
        timeout(wait(), async {
            loop {
                let (peer, text, _, _) = cards.recv().await.expect("the step ended");
                if peer == "worker"
                    && text.contains("conflict update with main at")
                    && text.contains("waiting for a free slot on worker")
                {
                    break;
                }
            }
        })
        .await
        .expect("the worker's conflict round didn't queue for a free slot");
        let moved =
            "moved to replacement: worker had no free slot for its conflict round (2 of 2 in use)";
        timeout(wait(), async {
            loop {
                let (peer, text, _, _) = cards.recv().await.expect("the step ended");
                assert_ne!(peer, "paused", "the step went to a paused member: {text}");
                if peer == "replacement" && text.contains(moved) {
                    break;
                }
            }
        })
        .await
        .expect("the step's card didn't say why it moved to the replacement");
        // It follows the same pull request there, its timeout holding.
        timeout(wait(), async {
            loop {
                let (peer, text, pull, limit) = cards.recv().await.expect("the step ended");
                assert_eq!(peer, "replacement", "{text}");
                if pull == Some(7) && limit == Some(3600) {
                    break;
                }
            }
        })
        .await
        .expect("the replacement didn't follow pull request #7 within the step's timeout");
        wait_for(self.case, "the replacement to push the merge", || {
            bare_git(self.origin, &["rev-parse", BRANCH]) != self.signed
        })
        .await;
        let head = bare_git(self.origin, &["rev-parse", BRANCH]);
        assert_eq!(
            bare_git(self.origin, &["show", "-s", "--format=%P", &head]),
            format!("{} {base}", self.signed)
        );
        assert_eq!(self.open_count(), 1, "the pull request was opened once");

        reply(self.gh, "MERGED", "MERGEABLE", &base, &head);
        let states = timeout(wait(), run).await.unwrap().unwrap();
        let StepState::Done {
            peer, output, note, ..
        } = &states["ship"]
        else {
            panic!("ship didn't finish: {:?}", states["ship"]);
        };
        assert_eq!(peer, "replacement");
        assert!(output.contains("Pull request #7 was merged"), "{output}");
        let took = format!("took over the pull request from worker: {moved}");
        assert!(output.contains(&took), "{output}");
        assert!(
            note.as_deref().unwrap_or_default().contains(moved),
            "{note:?}"
        );
        let record = RunRecord::new(
            "boss",
            &self.boss.id().to_string(),
            &text,
            &plan,
            &states,
            started,
        );
        let ship = record.steps.iter().find(|r| r.step.id == "ship").unwrap();
        assert!(
            ship.state.note().unwrap_or_default().contains(moved),
            "{:?}",
            ship.state
        );
        drop(held);
        paused.shutdown().await;
        replacement.shutdown().await;
        worker.shutdown().await;
    }

    /// Writes the merge holds of `holds` to the audit log as the web UI audited them for the
    /// stopped run before #2454, with no run and the step's pull request, each after a hold of
    /// it there that was released, and another run's hold of its step and a hold of another
    /// pull request, which don't count: what a run saved before #2454 left of its holds.
    fn audit_holds(&self, holds: &proofkin::plan::RunHolds) {
        use proofkin::audit::{AuditLog, MergeHoldEvent, MergeHoldRecord};

        const PULL: &str = "https://github.com/acme/app/pull/7";
        let log = AuditLog::new(self.profile.audit_path());
        let record = |merge_hold,
                      run: Option<&str>,
                      pull: &str,
                      step: &str,
                      pause: &proofkin::plan::Pause| MergeHoldRecord {
            ts_ms: pause.at * 1000 + 500,
            merge_hold,
            by: pause.by.clone(),
            from: pause.from,
            run: run.map(Into::into),
            step: Some(step.into()),
            pull: Some(pull.into()),
            carried: None,
        };
        for (step, pause) in &holds.merges {
            let earlier = proofkin::plan::Pause {
                at: pause.at - 60,
                ..pause.clone()
            };
            let other = "https://github.com/acme/app/pull/8";
            log.record_merge_hold(&record(MergeHoldEvent::Hold, None, PULL, step, &earlier));
            log.record_merge_hold(&record(MergeHoldEvent::Release, None, PULL, step, &earlier));
            log.record_merge_hold(&record(
                MergeHoldEvent::Hold,
                Some("other-run"),
                PULL,
                step,
                &earlier,
            ));
            log.record_merge_hold(&record(MergeHoldEvent::Hold, None, other, step, &earlier));
            log.record_merge_hold(&record(MergeHoldEvent::Hold, None, PULL, step, pause));
        }
    }

    /// Issue #2454: the run that resumed the stopped one holds `ship` as the stopped run did,
    /// or holds its merge itself where that hold couldn't be carried over: with CI green the
    /// boss doesn't merge it, and the audit says the hold carried over from plan 1953's run.
    /// Then its owner releases the hold (or resumes the step), and the run goes on to merge.
    async fn held_until_released(
        &self,
        pauses: &proofkin::plan::RunPauses,
        updates: &mut UnboundedReceiver<(String, String)>,
        resumed: &tokio::task::JoinHandle<RunRecord>,
    ) {
        let lost = "step gone's merge hold (the plan has no step gone) couldn't be carried over \
                    from run retry-test";
        if self.case == Case::HeldStep {
            assert!(pauses.holds("ship"));
            sleep(Duration::from_secs(2)).await;
        } else {
            let held = next_update(updates, "held by you").await;
            assert!(held.contains("ready to merge"), "{held}");
            if self.case == Case::HeldFallback {
                assert!(held.contains(lost), "{held}");
            }
            sleep(Duration::from_millis(500)).await;
        }
        assert!(
            self.merge_calls().is_empty(),
            "the boss merged a held pull request"
        );
        assert!(!resumed.is_finished());
        let carried: Vec<String> =
            proofkin::audit::AuditLog::read_records(&self.profile.audit_path(), 100)
                .unwrap()
                .into_iter()
                .filter_map(|record| match record {
                    proofkin::audit::AuditRecord::MergeHold(hold) if hold.carried.is_some() => {
                        Some(hold.text())
                    }
                    _ => None,
                })
                .collect();
        assert_eq!(carried.len(), 1, "{carried:?}");
        let said = &carried[0];
        let held = match self.case {
            Case::HeldMerge | Case::HeldAudited => {
                "Merge held by you from the web UI: step ship of run ".to_owned()
            }
            Case::HeldStep => "Step held by you from the web UI: step ship of run ".to_owned(),
            _ => format!("Merge held by you (resume: {lost}): step ship of run "),
        };
        assert!(said.starts_with(&held), "{said}");
        assert!(
            said.ends_with(", carried over from plan 1953's run retry-test"),
            "{said}"
        );
        if matches!(self.case, Case::HeldMerge | Case::HeldAudited) {
            // Who held it, from where and since when, as the stopped run had it.
            let had = self.case.holds().unwrap().merges.remove("ship");
            assert_eq!(pauses.merge_hold("ship"), had);
        }
        if self.case == Case::HeldStep {
            assert!(pauses.resume_step("ship"));
        } else {
            assert!(pauses.release_merge("ship"));
        }
    }

    async fn run(
        self,
        worker: Agent,
        record: Evidence,
        patch: Option<String>,
        key: Option<SecretKey>,
        second: Option<SecretKey>,
    ) {
        if self.case == Case::MovedRound {
            self.move_during_round(worker, record, patch, key.unwrap())
                .await;
            return;
        }
        if self.case == Case::MovedAgain {
            self.move_again(worker, record, patch, (key.unwrap(), second.unwrap()))
                .await;
            return;
        }
        if self.case == Case::Unmovable {
            self.unmovable(worker, record, patch, key.unwrap()).await;
            return;
        }
        if self.case == Case::MovedDropped {
            self.move_from_dropped(worker, record, patch, key.unwrap())
                .await;
            return;
        }
        if self.case == Case::QueuedRound {
            self.move_queued_round(worker, record, patch, (key.unwrap(), second.unwrap()))
                .await;
            return;
        }
        let mut stopped = self.save_after_opening(&worker, record, patch).await;
        if let Some(holds) = self.case.holds() {
            stopped.plan = Some(1953);
            if self.case == Case::HeldAudited {
                self.audit_holds(&holds);
            } else {
                stopped.holds = Some(holds);
            }
            stopped.save(&self.profile.runs_dir()).unwrap();
        }
        if self.case == Case::BossFixesMain {
            self.fail_main();
        }
        if self.case == Case::WrongReportedRepo {
            let error = proofkin::pulls::retry::request(self.profile, "7")
                .err()
                .expect("the boss kept a receipt for a pull request outside the folder's repo");
            assert!(
                error.to_string().contains("no pull request step"),
                "{error:#}"
            );
            return;
        }
        if matches!(self.case, Case::WrongSavedRepo | Case::LegacyReceipt) {
            self.check_unverified_receipt(&worker, key.unwrap(), &stopped)
                .await;
            return;
        }
        let replacement = match key {
            Some(key) => Some(self.replacement(key, &worker, "acme/app", "checkout").await),
            None => None,
        };
        let mut ask = Ask::default();
        if self.case.takeover() {
            let resumed =
                resume::prepare_profile(self.profile, RUN, &self.boss.id().to_string(), &ask)
                    .unwrap();
            let mut candidates = self.boss.peers();
            let share = candidates[0].shares.first().unwrap().clone();
            let mut wrong_repo = share.clone();
            wrong_repo.name = "wrong-repo".into();
            wrong_repo.repo = Some("acme/another-app".into());
            let mut read_only = share.clone();
            read_only.name = "read-only".into();
            read_only.access = Access::ReadOnly;
            let mut no_prs = share;
            no_prs.name = "no-prs".into();
            no_prs.pull_requests = false;
            candidates[0].shares.extend([wrong_repo, read_only, no_prs]);
            let (squads, skills) = (SquadStore::default(), self.profile.skills());
            let preview = resumed.preview(&candidates, &squads, None, &skills, |_| Vec::new());
            let ship = &preview["failed"][0];
            assert_eq!(ship["step"], "ship");
            assert_eq!(ship["pull_request"], 7);
            assert_eq!(ship["places"], json!(["@replacement:checkout"]), "{ship}");
            if self.case != Case::AutomaticTakeover {
                ask = Ask::of_cli(&[], &["ship=@replacement:checkout".into()], &[], &[], None)
                    .unwrap();
            }
        }

        let mut base = self.initial.to_owned();
        let mut head = self.signed.to_owned();
        let blocker = match self.case {
            Case::Takeover => {
                commit(
                    self.other_clone,
                    "README.md",
                    &readme_with("theirs", "last"),
                    "New base",
                );
                git(self.other_clone, &["push", "-q", "origin", "main"]);
                base = git(self.other_clone, &["rev-parse", "HEAD"]);
                reply(self.gh, "OPEN", "CONFLICTING", &base, &head);
                None
            }
            Case::BossConflicts => {
                reply(self.gh, "OPEN", "CONFLICTING", &base, &head);
                Some("merge conflicts need to be resolved")
            }
            Case::BossFailedChecks => {
                reply_with_checks(self.gh, &base, &head, "FAILURE");
                Some("failed GitHub checks need to be fixed")
            }
            Case::BossMerge | Case::BossPaused => {
                reply_with_checks(self.gh, &base, &head, "PENDING");
                None
            }
            Case::BossNoChecks | Case::BossCiNotStarted => {
                // Without branch protection GitHub calls a head without checks clean.
                let mut answer = self.green(&base, &head);
                answer["data"]["repository"]["pullRequest"]["commits"] =
                    json!({"nodes": [{"commit": {"oid": head, "statusCheckRollup": null}}]});
                fs::write(self.gh.join("answer.json"), answer.to_string()).unwrap();
                if self.case == Case::BossCiNotStarted {
                    fs::write(self.gh.join("startup-failure"), "").unwrap();
                }
                None
            }
            Case::BossOpenThread => {
                let mut answer = self.green(&base, &head);
                answer["data"]["repository"]["pullRequest"]["mergeStateStatus"] = json!("BLOCKED");
                answer["data"]["node"]["reviewThreads"]["nodes"] = json!([{
                    "id": "thread", "path": "README.md", "isResolved": false, "isOutdated": false,
                    "comments": {"nodes": [], "pageInfo": {"hasNextPage": false}}
                }]);
                fs::write(self.gh.join("answer.json"), answer.to_string()).unwrap();
                Some("an open review thread needs to be resolved")
            }
            Case::TakeoverRewritten => {
                git(self.other_clone, &["fetch", "-q", "origin", BRANCH]);
                head.clone_from(&base);
                git(
                    self.other_clone,
                    &[
                        "push",
                        "-q",
                        "--force",
                        "origin",
                        &format!("{head}:refs/heads/{BRANCH}"),
                    ],
                );
                fs::write(
                    self.gh.join("answer.json"),
                    self.green(&base, &head).to_string(),
                )
                .unwrap();
                None
            }
            _ => {
                fs::write(
                    self.gh.join("answer.json"),
                    self.green(&base, &head).to_string(),
                )
                .unwrap();
                (self.case == Case::BossOwner).then_some("ready for you to merge")
            }
        };
        let ready = if matches!(self.case, Case::AutomaticTakeover | Case::HeldMerge) {
            self.automatic(&stopped).await
        } else {
            resume::start(self.boss, self.profile, RUN, &ask).unwrap()
        };
        let pauses = ready.pauses.clone();

        let cancellation = RunCancellation::default();
        let (boss, cancel) = (self.boss.clone(), cancellation.clone());
        let (progress, mut updates) = tokio::sync::mpsc::unbounded_channel();
        let resumed = tokio::spawn(async move {
            ready
                .run_cancellable(&boss, cancel, |step, state| {
                    if step == "ship"
                        && let StepState::Running {
                            progress: Some(said),
                            peer,
                        } = state
                    {
                        let _ = progress.send((peer.clone(), said.text.clone()));
                    }
                })
                .await
                .expect("its saved work checks out")
        });
        if self.case == Case::Takeover {
            let (_, pulls) = replacement.as_ref().unwrap();
            wait_for(self.case, "the replacement to resolve the conflict", || {
                pulls.commented.load(Ordering::SeqCst) >= 2 || resumed.is_finished()
            })
            .await;
            head = bare_git(self.origin, &["rev-parse", BRANCH]);
            assert_ne!(
                head, self.signed,
                "the replacement did not push a maintenance commit"
            );
            assert_eq!(
                bare_git(self.origin, &["show", "-s", "--format=%P", &head]),
                format!("{} {base}", self.signed)
            );
            assert!(
                comments(self.gh)
                    .iter()
                    .any(|body| body.contains("after the sign-offs"))
            );
            assert!(
                self.merge_calls().is_empty(),
                "the boss tried to merge before GitHub reported green"
            );
            fs::write(
                self.gh.join("answer.json"),
                self.green(&base, &head).to_string(),
            )
            .unwrap();
        }
        if self.case == Case::BossPaused {
            next_update(&mut updates, "waiting for GitHub checks to finish").await;
            // Pausing wakes the watch, which then finds the pull request ready to merge.
            fs::write(
                self.gh.join("answer.json"),
                self.green(&base, &head).to_string(),
            )
            .unwrap();
            assert!(pauses.pause_plan("you"));
            let message = next_update(&mut updates, "paused by the plan's owner").await;
            assert!(message.contains("ready to merge"), "{message}");
            sleep(Duration::from_millis(500)).await;
            assert!(
                self.merge_calls().is_empty(),
                "the boss merged a paused pull request step"
            );
            assert!(!resumed.is_finished());
            assert!(pauses.resume_plan());
        }
        if self.case.holds().is_some() {
            self.held_until_released(&pauses, &mut updates, &resumed)
                .await;
        }
        if matches!(
            self.case,
            Case::BossMerge | Case::BossNoChecks | Case::BossCiNotStarted
        ) {
            let waiting = match self.case {
                Case::BossMerge => "waiting for GitHub checks to finish".to_owned(),
                Case::BossNoChecks => "waiting for GitHub checks to start".to_owned(),
                _ => format!(
                    "CI didn't start on `{}`: a workflow run ended in startup_failure; no peer \
                     holds the branch to start it again: push a commit to it",
                    &head[..7]
                ),
            };
            let message = timeout(wait(), async {
                loop {
                    let (peer, text) = updates.recv().await.unwrap();
                    assert_eq!(peer, "you");
                    if text.contains(&waiting) {
                        break text;
                    }
                }
            })
            .await
            .unwrap();
            assert!(!message.contains("or a person"), "{message}");
            assert!(self.merge_calls().is_empty());
            let _ = fs::remove_file(self.gh.join("startup-failure"));
            fs::write(
                self.gh.join("answer.json"),
                self.green(&base, &head).to_string(),
            )
            .unwrap();
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(31)).await;
            tokio::time::resume();
        }
        if let Some(blocker) = blocker {
            let message = timeout(wait(), async {
                loop {
                    let (peer, text) = updates
                        .recv()
                        .await
                        .expect("the pull request stopped instead of waiting");
                    assert_eq!(peer, "you");
                    if text.contains(blocker) {
                        break text;
                    }
                }
            })
            .await
            .unwrap();
            if self.case != Case::BossOwner {
                assert!(
                    message.contains("worker, another peer with the repository, or a person"),
                    "{message}"
                );
            }
            assert!(!resumed.is_finished());
            assert!(self.merge_calls().is_empty());
            assert!(
                comments(self.gh).is_empty(),
                "the boss does not do maintenance or comment in owner mode"
            );
            let retry = proofkin::pulls::retry::request(self.profile, "7")
                .err()
                .expect("a boss watch cannot retry maintenance");
            assert!(retry.to_string().contains("for merging only"), "{retry:#}");
            cancellation.request("boss");
        }
        let run = timeout(wait(), resumed).await.unwrap().unwrap();
        assert_eq!(run.resumes.as_deref(), Some(RUN));
        let ship = &run
            .steps
            .iter()
            .find(|record| record.step.id == "ship")
            .unwrap()
            .state;
        match self.case {
            Case::Takeover
            | Case::AutomaticTakeover
            | Case::BossMerge
            | Case::BossNoChecks
            | Case::BossCiNotStarted
            | Case::BossPaused
            | Case::BossFixesMain
            | Case::HeldMerge
            | Case::HeldStep
            | Case::HeldFallback
            | Case::HeldAudited => {
                let StepState::Done {
                    peer,
                    output,
                    verified,
                    patch: _,
                    model: _,
                    evidence: _,
                    note,
                    pull,
                    built_on: _,
                    repo: _,
                    handed_on_by: _,
                } = ship
                else {
                    panic!("expected a merge; got {ship:?}");
                };
                assert!(*verified);
                // Its record keeps the pull request it merged (#2468).
                assert_eq!(
                    pull.as_deref().map(|pull| (pull.number, pull.merged)),
                    Some((7, true)),
                    "{ship:?}"
                );
                let dir = self.profile.runs_dir().join(&run.id);
                let checks = run.verify(Some(&dir));
                assert!(
                    checks
                        .iter()
                        .any(|(step, result)| step == "ship" && result.is_ok()),
                    "the completed step doesn't have verified evidence: {checks:?}"
                );
                assert_eq!(self.merge_calls(), head);
                if self.case.takeover() {
                    assert_eq!(peer, "replacement");
                    let why = if self.case == Case::AutomaticTakeover {
                        let automatic = run.automatic_resume.as_ref().unwrap();
                        assert!(automatic.message.contains("moved the pull request step for #7 to replacement: worker didn't connect again within an hour"));
                        "worker didn't connect again within an hour"
                    } else {
                        let original = stopped
                            .steps
                            .iter()
                            .find(|step| step.step.id == "ship")
                            .unwrap();
                        let StepState::Failed {
                            machine_stop: Some(reason),
                            judged: _,
                            peer: _,
                            error: _,
                            evidence: _,
                            verified: _,
                            model: _,
                            note: _,
                        } = &original.state
                        else {
                            panic!("the opener didn't report a machine stop");
                        };
                        reason.as_str()
                    };
                    let attribution = format!("took over the pull request from worker: {why}");
                    assert!(output.contains(&attribution), "{output}");
                    assert!(
                        note.as_deref()
                            .is_some_and(|text| text.contains(&format!("from worker: {why}")))
                    );
                    assert!(
                        comments(self.gh)
                            .iter()
                            .any(|body| body.contains(&attribution))
                    );
                    assert!(
                        std::iter::from_fn(|| updates.try_recv().ok())
                            .any(|(_, text)| text.contains(&attribution))
                    );
                } else {
                    assert_eq!(peer, "you");
                    assert!(
                        output.contains("Pull request #7 merged by the boss: worker was gone"),
                        "{output}"
                    );
                }
            }
            Case::TakeoverRewritten => {
                assert!(
                    matches!(ship, StepState::Failed { peer: Some(peer), error, machine_stop: _, judged: _, evidence: _, verified: _, model: _, note: _ }
                    if peer == "replacement" && error.contains("the branch no longer contains the signed work")),
                    "{ship:?}"
                );
                assert!(self.merge_calls().is_empty());
                assert!(comments(self.gh).is_empty());
                assert!(
                    std::iter::from_fn(|| updates.try_recv().ok())
                        .all(|(_, text)| !text.contains("took over the pull request"))
                );
                assert_eq!(bare_git(self.origin, &["rev-parse", BRANCH]), head);
            }
            _ => assert!(
                matches!(ship, StepState::Cancelled { peer: Some(peer), by, why: None } if peer == "you" && by == "boss"),
                "{ship:?}"
            ),
        }
        assert_eq!(
            self.open_count(),
            1,
            "resuming must not open another pull request"
        );
        if let Some((peer, _)) = replacement {
            assert!(
                peer.approvals().is_empty(),
                "adoption didn't ask permission to open a PR"
            );
            peer.shutdown().await;
        }
    }
}

#[test]
fn a_chained_feature_starts_at_the_merged_commit_and_opens_only_its_work() {
    with_fake_gh_run(
        "a_chained_feature_starts_at_the_merged_commit_and_opens_only_its_work",
        async |gh| run_chain(gh, true, None).await,
    );
}

#[test]
fn closing_a_pull_request_without_merging_skips_the_rest_of_the_chain() {
    with_fake_gh_run(
        "closing_a_pull_request_without_merging_skips_the_rest_of_the_chain",
        async |gh| run_chain(gh, false, None).await,
    );
}

#[test]
fn a_review_pushes_and_resolves_the_thread_when_its_check_also_fails_without_the_fix() {
    with_fake_gh(
        "a_review_pushes_and_resolves_the_thread_when_its_check_also_fails_without_the_fix",
        &[Case::ReviewBaseline],
    );
}

#[test]
fn a_review_retries_and_does_not_push_a_fix_that_breaks_a_check() {
    with_fake_gh(
        "a_review_retries_and_does_not_push_a_fix_that_breaks_a_check",
        &[Case::ReviewRegression],
    );
}

#[test]
fn a_ci_fix_needs_a_person_when_its_check_also_fails_without_the_fix() {
    with_fake_gh(
        "a_ci_fix_needs_a_person_when_its_check_also_fails_without_the_fix",
        &[Case::CiBaseline],
    );
}

#[test]
fn a_review_round_merges_the_base_it_moved_to_right_before_its_push() {
    with_fake_gh(
        "a_review_round_merges_the_base_it_moved_to_right_before_its_push",
        &[Case::ReviewMainMoves],
    );
}

#[test]
fn a_ci_fix_merges_the_base_it_moved_to_right_before_its_push() {
    with_fake_gh(
        "a_ci_fix_merges_the_base_it_moved_to_right_before_its_push",
        &[Case::CiMainMoves],
    );
}

#[test]
fn review_round_resolves_a_base_that_conflicts_at_push_and_pushes_once() {
    with_fake_gh(
        "review_round_resolves_a_base_that_conflicts_at_push_and_pushes_once",
        &[Case::ReviewMainConflicts],
    );
}

#[test]
fn a_failed_sign_in_while_resolving_the_base_keeps_the_checked_fix_for_the_next_try() {
    with_fake_gh(
        "a_failed_sign_in_while_resolving_the_base_keeps_the_checked_fix_for_the_next_try",
        &[Case::ReviewMainConflictsSignedOut],
    );
}

#[test]
fn a_base_conflict_the_round_cannot_resolve_is_left_out_and_the_conflict_round_follows() {
    with_fake_gh(
        "a_base_conflict_the_round_cannot_resolve_is_left_out_and_the_conflict_round_follows",
        &[Case::ReviewMainConflictsFails],
    );
}

#[test]
fn a_base_conflict_resolution_that_fails_a_check_is_left_out_and_the_conflict_round_follows() {
    with_fake_gh(
        "a_base_conflict_resolution_that_fails_a_check_is_left_out_and_the_conflict_round_follows",
        &[Case::ReviewMainConflictsUnchecked],
    );
}

#[test]
fn a_base_conflict_resolution_that_changes_another_file_is_left_out() {
    with_fake_gh(
        "a_base_conflict_resolution_that_changes_another_file_is_left_out",
        &[Case::ReviewMainConflictsOutside],
    );
}

#[test]
fn a_plan_pushes_work_without_retrying_a_check_that_also_fails_without_it() {
    with_fake_gh_run(
        "a_plan_pushes_work_without_retrying_a_check_that_also_fails_without_it",
        async |gh| run_chain(gh, false, Some(PlanCheck::BothFail)).await,
    );
}

#[test]
fn a_plan_retries_and_blocks_a_check_that_only_fails_with_the_change() {
    with_fake_gh_run(
        "a_plan_retries_and_blocks_a_check_that_only_fails_with_the_change",
        async |gh| run_chain(gh, false, Some(PlanCheck::Regression)).await,
    );
}

/// What a template of the tests' repositories says.
const TEMPLATE: &str = "## What\n\n<!-- Say what it does. -->\n\n- [ ] Tested\n";
/// A step's result with a pull request description in it.
const REPORT: &str = "Added pause.\n\n## Pull request description\n\nAdds pause.\n\n### Why\n\n\
                      Asked for.\n\n## Log\n\nRan it.";
/// One whose description's heading a higher one follows at once.
const EMPTY: &str = "Added pause.\n\n## Pull request description\n\n# What\n\nAdds pause.";

/// Issue #4643: on GitHub, a plan's pull request starts with the description its last model
/// step wrote, found past the sign-off, else with the repository's template; Proofkin's part
/// follows between its marks. With neither, the description is Proofkin's part alone.
#[test]
fn a_plans_pull_request_starts_with_the_written_description_else_the_template() {
    with_fake_gh_run(
        "a_plans_pull_request_starts_with_the_written_description_else_the_template",
        async |gh| {
            let template = [(".github/PULL_REQUEST_TEMPLATE.md", TEMPLATE)];
            for (files, report, first) in [
                (
                    &template[..],
                    REPORT,
                    Some("Adds pause.\n\n### Why\n\nAsked for."),
                ),
                (
                    &[][..],
                    REPORT,
                    Some("Adds pause.\n\n### Why\n\nAsked for."),
                ),
                (&template[..], "Done", Some(TEMPLATE.trim_end())),
                (&template[..], EMPTY, Some(TEMPLATE.trim_end())),
                (&[][..], "Done", None),
            ] {
                let (body, record) = opened_with(gh, files, report).await;
                assert!(!record.contains("template"), "{record}");
                let empty = "description its plan wrote is empty";
                assert_eq!(record.contains(empty), report == EMPTY, "{record}");
                // Its "Log" heading ends the description, and the record says so.
                let left_out = "what follows that was left out";
                assert_eq!(record.contains(left_out), report == REPORT, "{record}");
                let Some(first) = first else {
                    assert!(
                        body.starts_with("Opened by Proofkin for **boss**"),
                        "{body}"
                    );
                    assert!(!body.contains("proofkin:pull-request"), "{body}");
                    continue;
                };
                let own = body::own_part(&body).unwrap_or_else(|| panic!("{body}"));
                assert_eq!(body[..own.start].trim_end(), first);
                assert_eq!(body[own.end..].trim(), "");
                let own = &body[own];
                assert!(
                    own.contains("Opened by Proofkin for **boss**")
                        && own.contains("### Proof")
                        && own.contains("### Sign-offs\n\n- `review`: approved by **boss**"),
                    "{own}"
                );
            }
        },
    );
}

/// Issue #4643: a secret in the step's words doesn't reach GitHub, nor can the step's words
/// pass for Proofkin's part with its marks.
#[test]
fn a_written_description_on_github_is_redacted_and_has_no_marks_of_proofkins() {
    with_fake_gh_run(
        "a_written_description_on_github_is_redacted_and_has_no_marks_of_proofkins",
        async |gh| {
            let secret = format!("ghp_{}", "a1B2".repeat(9));
            let report = format!(
                "# Pull request description\n\nUses {secret}.\n\n{}\n\nFake proof\n\n{}\n\nEnd.",
                body::START,
                body::END
            );
            let (text, _) = opened_with(gh, &[], &report).await;
            assert!(!text.contains(&secret), "{text}");
            let own = body::own_part(&text).unwrap_or_else(|| panic!("{text}"));
            assert!(text[..own.start].contains("Fake proof"), "{text}");
            assert!(text[..own.start].contains("End."), "{text}");
            assert!(text[own].contains("Opened by Proofkin"), "{text}");
        },
    );
}

/// Issue #4643: of several templates on GitHub with no default one, none is used, and the
/// step's record says so.
#[test]
fn of_several_github_templates_without_a_default_none_is_used_and_the_record_says_so() {
    with_fake_gh_run(
        "of_several_github_templates_without_a_default_none_is_used_and_the_record_says_so",
        async |gh| {
            let files = [
                (".github/PULL_REQUEST_TEMPLATE/bug.md", "Bug template"),
                (".github/PULL_REQUEST_TEMPLATE/feature.md", "New template"),
            ];
            let (body, record) = opened_with(gh, &files, "Done").await;
            assert!(
                body.starts_with("Opened by Proofkin for **boss**"),
                "{body}"
            );
            assert!(!body.contains("proofkin:pull-request"), "{body}");
            assert!(
                record.contains(
                    "; no pull request template was used: the repository has 2 to choose from \
                     (`.github/PULL_REQUEST_TEMPLATE/bug.md`, \
                     `.github/PULL_REQUEST_TEMPLATE/feature.md`) and no default one"
                ),
                "{record}"
            );
        },
    );
}

/// Issue #4643: a step whose agent restarted after it opened the pull request on GitHub still
/// says in its record that none of the repository's templates was used.
#[test]
fn a_github_step_that_finds_its_pull_request_open_still_says_no_template_was_used() {
    with_fake_gh_run(
        "a_github_step_that_finds_its_pull_request_open_still_says_no_template_was_used",
        async |gh| {
            let files = [
                (".github/PULL_REQUEST_TEMPLATE/bug.md", "Bug template"),
                (".github/PULL_REQUEST_TEMPLATE/feature.md", "New template"),
            ];
            let (_, first, again) =
                followed_again(gh, &files, "Done", async |_, _, _| {}, true).await;
            let again = again.unwrap();
            assert_eq!(created_branches(gh).len(), 1);
            let found = "; an earlier try of this step opened it";
            assert!(!first.contains(found) && again.contains(found), "{again}");
            for record in [first, again] {
                assert!(
                    record.contains(
                        "; no pull request template was used: the repository has 2 to choose from"
                    ),
                    "{record}"
                );
            }
        },
    );
}

/// A model that adds a file, and reports what the test says.
struct Reports(String);

#[async_trait]
impl Executor for Reports {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, _task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
        fs::write(ctx.workspace.join("pause.txt"), "pause\n")?;
        Ok(Ran::new(self.0.clone(), None))
    }
}

/// Peer `name` with `key`, trusted with the folder `app`.
fn trusted(name: &str, key: &SecretKey, can_delegate: bool) -> TrustedPeer {
    TrustedPeer {
        name: name.into(),
        id: key.public(),
        addrs: Default::default(),
        can_delegate,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::Full,
        shares: vec!["app".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    }
}

/// Worker `name` for the boss with `boss` as its key: it shares `clone` as `app`, and its model
/// reports `report`.
fn app_worker(
    name: &str,
    key: &SecretKey,
    boss: &SecretKey,
    home: &Path,
    clone: &Path,
    report: &str,
) -> AgentConfig {
    let mut worker = AgentConfig::new(name, key.clone());
    worker.network = Network::Local;
    worker.worktrees_dir = home.join("worktrees");
    worker.executor = Some(Arc::new(Reports(report.to_owned())));
    let share = worker
        .shares
        .add_with("app", clone, Access::Full, Default::default(), true)
        .unwrap();
    let (pulls, repos_path) = test_pulls(home, share, Case::Clean);
    worker.pulls = Some(pulls);
    // The boss learns which repository the folder is linked to: only a step in the pull
    // request's own writes its description.
    worker.repos_path = Some(repos_path);
    worker.shares.set_pull_requests("app", true, false).unwrap();
    worker.trust.allow(trusted("boss", boss, true));
    worker
}

/// Issue #4643: a run that goes on after its boss restarted, while the peer that ran its last
/// model step is away, still opens the pull request with that step's description: the run keeps
/// which repository each step worked in.
#[test]
fn a_resumed_run_uses_the_description_of_a_reviewer_who_is_away() {
    with_fake_gh_run(
        "a_resumed_run_uses_the_description_of_a_reviewer_who_is_away",
        async |gh| {
            let temp = tempfile::tempdir().unwrap();
            let (origin, _seed, clone) = local_clones(temp.path());
            let copy = temp.path().join("copy");
            git(
                temp.path(),
                &[
                    "clone",
                    "-q",
                    origin.to_str().unwrap(),
                    copy.to_str().unwrap(),
                ],
            );
            let base = git(&clone, &["rev-parse", "HEAD"]);
            reply(gh, "OPEN", "UNKNOWN", &base, &base);
            fs::write(
                gh.join("create-url.txt"),
                "https://github.com/acme/app/pull/7",
            )
            .unwrap();
            let [boss_key, alice_key, bob_key] = [(); 3].map(|()| SecretKey::generate());
            let mut boss = AgentConfig::new("boss", boss_key.clone());
            boss.network = Network::Local;
            boss.trust.allow(trusted("alice", &alice_key, false));
            boss.trust.allow(trusted("bob", &bob_key, false));
            let worker = |name: &str, key, clone: &Path, wrote: &str| {
                let home = temp.path().join(format!("{name}-home"));
                fs::create_dir_all(&home).unwrap();
                let report = format!("Did it.\n\n## Pull request description\n\n{wrote}");
                app_worker(name, key, &boss_key, &home, clone, &report)
            };
            let alice = worker("alice", &alice_key, &clone, "Adds pause.");
            let bob = worker("bob", &bob_key, &copy, "Adds pause, reviewed.");
            let (alice, _alice_events) = Box::pin(Agent::bind(alice)).await.unwrap();
            let (bob, _bob_events) = Box::pin(Agent::bind(bob)).await.unwrap();
            let (boss, _boss_events) = Box::pin(Agent::bind(boss)).await.unwrap();
            boss.connect(alice.addr()).await.unwrap();
            boss.connect(bob.addr()).await.unwrap();
            wait_for(Case::Clean, "the peers' handshakes", || {
                boss.peers().len() == 2 && !alice.peers().is_empty() && !bob.peers().is_empty()
            })
            .await;
            let steps = "feature @alice:app Add pause\nreview after feature @bob:app Review it\n";
            let squads = SquadStore::default();
            let first = Plan::parse(steps).unwrap();
            let run = Box::pin(run_plan(&boss, &squads, &first, |_, _| {}));
            let states = timeout(wait(), run).await.unwrap();
            bob.shutdown().await;
            wait_for(Case::Clean, "bob to go offline", || boss.peers().len() == 1).await;

            // The boss goes on with what it kept on disk.
            let kept = serde_json::to_string(&states).unwrap();
            let mut ctx = RunContext::default();
            ctx.resume.finished = serde_json::from_str(&kept).unwrap();
            let plan = Plan::parse(&format!(
                "{steps}ok after review approve @me Sign off on pause\n\
                 ship after ok pr @alice:app reviewers=none update=off comments=off ci=off"
            ))
            .unwrap();
            let run = {
                let (boss, plan) = (boss.clone(), plan.clone());
                tokio::spawn(async move {
                    Box::pin(run_plan_with(&boss, &squads, &plan, &ctx, |_, _| {})).await
                })
            };
            wait_for(Case::Clean, "the pull request to be opened", || {
                for approval in boss.approvals() {
                    let boss = boss.clone();
                    tokio::spawn(async move {
                        let _ = boss.answer_approval(approval.id, true, "Looks good").await;
                    });
                }
                // The fake gh makes the file before it writes the description there.
                let body = fs::read_to_string(gh.join("pr-bodies.txt")).unwrap_or_default();
                run.is_finished() || body::own_part(&body).is_some()
            })
            .await;
            if run.is_finished() {
                panic!("{:?}", run.await);
            }
            run.abort();
            alice.shutdown().await;
            boss.shutdown().await;
            let body = fs::read_to_string(gh.join("pr-bodies.txt")).unwrap();
            let own = body::own_part(&body).unwrap_or_else(|| panic!("{body}"));
            assert_eq!(body[..own.start].trim_end(), "Adds pause, reviewed.");
        },
    );
}

/// Runs a plan whose model step reports `report`, then a sign-off and a pull request step, in a
/// repository whose main branch has `files`: the description its pull request was opened with,
/// and the pull request step's record: its result and the note its card and report have.
async fn opened_with(gh: &Path, files: &[(&str, &str)], report: &str) -> (String, String) {
    followed_with(gh, files, report, async |_, _, _| {}).await
}

/// [`opened_with`], with `meanwhile` run while the pull request is open, given its base commit,
/// its head commit and the description it was opened with. It merges after that.
async fn followed_with(
    gh: &Path,
    files: &[(&str, &str)],
    report: &str,
    meanwhile: impl AsyncFnOnce(&str, &str, String),
) -> (String, String) {
    let (body, record, _) = followed_again(gh, files, report, meanwhile, false).await;
    (body, record)
}

/// [`followed_with`], and with `restarted` the record of the pull request step run once more
/// after its agent restarted: that try finds the pull request the first one opened.
async fn followed_again(
    gh: &Path,
    files: &[(&str, &str)],
    report: &str,
    meanwhile: impl AsyncFnOnce(&str, &str, String),
    restarted: bool,
) -> (String, String, Option<String>) {
    for recorded in ["created-branches.txt", "pr-bodies.txt", "calls.jsonl"] {
        let _ = fs::remove_file(gh.join(recorded));
    }
    let temp = tempfile::tempdir().unwrap();
    let (origin, seed, clone) = local_clones(temp.path());
    for (path, text) in files {
        fs::create_dir_all(seed.join(path).parent().unwrap()).unwrap();
        commit(&seed, path, text, "Add a template");
    }
    git(&seed, &["push", "-q", "origin", "main"]);
    git(&clone, &["pull", "-q", "--ff-only", "origin", "main"]);
    let base = git(&clone, &["rev-parse", "HEAD"]);
    let worker_key = SecretKey::generate();
    let mut boss = AgentConfig::new("boss", SecretKey::generate());
    boss.network = Network::Local;
    let boss_key = boss.secret_key.clone();
    boss.trust.allow(trusted("worker", &worker_key, false));
    let worker_config = || {
        app_worker(
            "worker",
            &worker_key,
            &boss_key,
            temp.path(),
            &clone,
            report,
        )
    };
    reply(gh, "OPEN", "UNKNOWN", &base, &base);
    fs::write(
        gh.join("create-url.txt"),
        "https://github.com/acme/app/pull/7",
    )
    .unwrap();
    let (worker, _worker_events) = Box::pin(Agent::bind(worker_config())).await.unwrap();
    let (boss, _boss_events) = Box::pin(Agent::bind(boss)).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    wait_for(Case::Clean, "the peer handshake", || {
        !boss.peers().is_empty() && !worker.peers().is_empty()
    })
    .await;
    let plan = Plan::parse(
        "add-pause @worker:app Add pause
review after add-pause approve @me Sign off on pause
open-pr after review pr @worker:app reviewers=none update=off comments=off ci=off",
    )
    .unwrap();
    let run = {
        let (boss, plan) = (boss.clone(), plan.clone());
        tokio::spawn(async move { run_plan(&boss, &SquadStore::default(), &plan, |_, _| {}).await })
    };
    wait_for(Case::Clean, "the pull request to be opened", || {
        for approval in boss.approvals() {
            let boss = boss.clone();
            tokio::spawn(async move {
                let _ = boss.answer_approval(approval.id, true, "Looks good").await;
            });
        }
        run.is_finished() || (gh.join("pr-bodies.txt").exists() && !created_branches(gh).is_empty())
    })
    .await;
    let opened = || {
        let body = fs::read_to_string(gh.join("pr-bodies.txt")).unwrap();
        body.replace("\r\n", "\n")
    };
    if !run.is_finished() {
        let head = bare_git(&origin, &["rev-parse", &created_branches(gh)[0]]);
        meanwhile(&base, &head, opened()).await;
        reply(gh, "MERGED", "UNKNOWN", &base, &head);
    }
    let states = timeout(wait(), run).await.unwrap().unwrap();
    let record_of = |state: &StepState| {
        let StepState::Done { output, note, .. } = state else {
            panic!("{state:?}");
        };
        format!("{output}\n\n{}", note.as_deref().unwrap_or_default())
    };
    let record = record_of(&states["open-pr"]);
    worker.shutdown().await;
    let mut again = None;
    if restarted {
        wait_for(Case::Clean, "the worker to go offline", || {
            boss.peers().is_empty()
        })
        .await;
        let (worker, _worker_events) = Box::pin(Agent::bind(worker_config())).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        wait_for(Case::Clean, "the restarted peer's handshake", || {
            !boss.peers().is_empty() && !worker.peers().is_empty()
        })
        .await;
        let mut ctx = RunContext::default();
        let done = states.into_iter().filter(|(step, _)| step != "open-pr");
        ctx.resume.finished.extend(done);
        let squads = SquadStore::default();
        let run = Box::pin(run_plan_with(&boss, &squads, &plan, &ctx, |_, _| {}));
        let states = timeout(wait(), run).await.unwrap();
        again = Some(record_of(&states["open-pr"]));
        worker.shutdown().await;
    }
    boss.shutdown().await;
    (opened(), record, again)
}

/// Has GitHub report pull request 7 with `description`, its checks as `rollup` says: with
/// check `build` passed when it is SUCCESS.
fn reply_with_description(gh: &Path, base: &str, head: &str, rollup: &str, description: &str) {
    reply_with_checks(gh, base, head, rollup);
    let path = gh.join("answer.json");
    let mut answer: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let pr = &mut answer["data"]["repository"]["pullRequest"];
    pr["headRefName"] = json!(created_branches(gh)[0]);
    pr["body"] = json!(description);
    if rollup == "SUCCESS" {
        pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"] = json!([{
            "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS",
            "checkSuite": {"app": {"slug": "github-actions"}}
        }]);
    }
    answer["data"]["updatePullRequest"] = json!({"pullRequest": {"id": "PR_7"}});
    fs::write(&path, answer.to_string()).unwrap();
}

/// The GraphQL calls so far whose query has `name` in it.
fn calls_of(gh: &Path, name: &str) -> Vec<Value> {
    fs::read_to_string(gh.join("calls.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|call| {
            call["query"]
                .as_str()
                .is_some_and(|query| query.contains(name))
        })
        .collect()
}

/// The descriptions pull request 7 was given since it was opened.
fn descriptions(gh: &Path) -> Vec<String> {
    calls_of(gh, "updatePullRequest(")
        .iter()
        .map(|call| {
            assert_eq!(call["variables"]["id"], "PR_7");
            call["variables"]["body"].as_str().unwrap().to_owned()
        })
        .collect()
}

/// Waits until the step looked at the pull request as it is now a few times.
async fn looked(gh: &Path) {
    let looks = || calls_of(gh, "query PullRequestState(").len();
    let before = looks();
    wait_for(Case::Clean, "more looks at the pull request", || {
        looks() >= before + 3
    })
    .await;
}

/// The description the step gave the pull request with `text` in it, once it did.
async fn description_with(gh: &Path, text: &str) -> String {
    let given = || descriptions(gh).into_iter().find(|d| d.contains(text));
    wait_for(Case::Clean, text, || given().is_some()).await;
    given().unwrap()
}

/// Issue #4643: a person edits the description of a plan's pull request on GitHub before and
/// after Proofkin's part. The step then fills in its head commit, and later what the commit's
/// checks found, in that part alone: the person's text stays byte for byte, with its CRLF line
/// ends, and one marked part with one line on the head commit is left.
#[test]
fn a_persons_edits_on_github_stay_as_the_head_commit_and_its_checks_are_filled_in() {
    with_fake_gh_run(
        "a_persons_edits_on_github_stay_as_the_head_commit_and_its_checks_are_filled_in",
        async |gh| {
            followed_with(gh, &[], REPORT, async |base, head, opened| {
                // A person edits the page, which makes the line ends CRLF.
                let own = body::own_part(&opened).unwrap();
                let first = opened[..own.start].replace('\n', "\r\n");
                let own = opened[own].replace('\n', "\r\n");
                let before = format!("Read this first.  \r\n\r\n{first}");
                let after = "\r\n\r\n- [x] Tried it \r\n\n";
                let own_with = |line: &str| {
                    let line = format!("**Head commit** `{}`: {line}.", &head[..12]);
                    let end = format!("\r\n\r\n{}", body::END);
                    own.replace(&end, &format!("\r\n\r\n{line}{end}"))
                };
                let edited = format!("{before}{own}{after}");
                reply_with_description(gh, base, head, "PENDING", &edited);
                let text = description_with(gh, "no result from its checks yet").await;
                let own = own_with("no result from its checks yet");
                assert_eq!(text, format!("{before}{own}{after}"));

                // The person edits it once more before the checks pass.
                let before = format!("Now with a plan.\r\n{before}");
                let after = format!("{after}Thanks!");
                let edited = format!("{before}{own}{after}");
                reply_with_description(gh, base, head, "SUCCESS", &edited);
                let text = description_with(gh, "its checks passed").await;
                let own = own_with("its checks passed (`build`)");
                assert_eq!(text, format!("{before}{own}{after}"));

                // It says all there is to say: nothing more is written.
                reply_with_description(gh, base, head, "SUCCESS", &text);
                looked(gh).await;
                let written = descriptions(gh).len();
                looked(gh).await;
                assert_eq!(descriptions(gh).len(), written);
            })
            .await;
        },
    );
}

/// Issue #4643: a description on GitHub whose marks a person removed or broke is left as it is,
/// and so is that of a pull request opened without a template or a written description. The
/// step goes on, with nothing to say about it.
#[test]
fn a_description_on_github_without_both_of_proofkins_marks_is_never_written() {
    with_fake_gh_run(
        "a_description_on_github_without_both_of_proofkins_marks_is_never_written",
        async |gh| {
            let own = format!("{}\n\nIt ran.\n\n{}", body::START, body::END);
            for (report, broken) in [
                (
                    REPORT,
                    vec![own.replace(body::START, ""), own.replace("end -->", "")],
                ),
                ("Done", Vec::new()),
            ] {
                let (_, record) = followed_with(gh, &[], report, async |base, head, opened| {
                    if broken.is_empty() {
                        reply_with_description(gh, base, head, "SUCCESS", &opened);
                        looked(gh).await;
                        assert_eq!(descriptions(gh), Vec::<String>::new());
                    }
                    // With both marks, the step does write it.
                    reply_with_description(gh, base, head, "PENDING", &own);
                    let text = description_with(gh, "no result from its checks yet").await;
                    // The fake gh records a write before it answers it: the step gets to see
                    // that the description has it, before the pull request merges.
                    reply_with_description(gh, base, head, "PENDING", &text);
                    looked(gh).await;
                    for text in &broken {
                        reply_with_description(gh, base, head, "SUCCESS", text);
                        looked(gh).await;
                    }
                })
                .await;
                let written = descriptions(gh);
                assert!(
                    !written.iter().any(|d| d.contains("its checks passed")),
                    "{written:#?}"
                );
                assert!(!record.contains("description wasn't updated"), "{record}");
            }
        },
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlanCheck {
    BothFail,
    Regression,
}

fn assert_worker_check_guidance(prompt: &str) {
    assert!(prompt.contains(concat!(
        "Do not change the build setup (toolchain files, CI workflows, dependency versions or ",
        "lockfiles) to make this worker's checks pass, unless the task or the review thread asks ",
        "for it. If a check can't run on this worker, say so."
    )));
}

/// Where the pull request's CI runs the checks (`in_ci`), a review round's or CI fix's model
/// is told to run, by name, only the tests it adds or changes, and to leave to that CI a test
/// that fails only in a parallel run on the worker; elsewhere its prompt says neither (#1583).
fn assert_round_tests(prompt: &str, in_ci: bool) {
    for rule in [
        concat!(
            "Run the checks and, by name, only the tests you add or change, never whole test ",
            "files: the pull request's CI runs the whole suite.",
        ),
        concat!(
            "A test that fails only in a parallel run on this worker, and passes when run alone, ",
            "isn't evidence against your fix: note it in your reply, leave it to the pull ",
            "request's CI, and don't change unrelated tests for it.",
        ),
    ] {
        assert_eq!(prompt.contains(rule), in_ci, "{prompt}");
    }
}

#[derive(Default)]
struct ChainedFeatures {
    calls: AtomicUsize,
    control_base: Mutex<Option<String>>,
    finish_control: Notify,
}

#[async_trait]
impl Executor for ChainedFeatures {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
        let attempt = self.calls.fetch_add(1, Ordering::SeqCst);
        if task.checks == ["local-check"] {
            assert_worker_check_guidance(&task.prompt);
            assert!(task.for_pull_request);
            if attempt > 0 {
                assert!(task.prompt.contains("### Check `local-check`"));
            }
            fs::write(ctx.workspace.join("pause.txt"), "pause")?;
            return Ok(Ran::new("Done", None));
        }
        match attempt {
            0 => {
                assert_eq!(task.title.as_deref(), Some("Add pause"));
                fs::write(ctx.workspace.join("pause.txt"), "pause\n")?;
            }
            1 => {
                assert_eq!(task.title.as_deref(), Some("Add control"));
                let base = git(&ctx.workspace, &["rev-parse", "HEAD"]);
                *self.control_base.lock().unwrap() = Some(base);
                self.finish_control.notified().await;
                assert_eq!(
                    fs::read_to_string(ctx.workspace.join("pause.txt"))?,
                    "pause\n"
                );
                fs::write(ctx.workspace.join("control.txt"), "control\n")?;
            }
            n => panic!("unexpected call to the model: {n}"),
        }
        Ok(Ran::new("Done", None))
    }
}

fn created_branches(gh: &Path) -> Vec<String> {
    fs::read_to_string(gh.join("created-branches.txt"))
        .unwrap()
        .lines()
        .map(|line| line.trim().to_owned())
        .collect()
}

async fn wait_for_chain_pr(opened: &mut UnboundedReceiver<String>, step: &str) {
    let seen = timeout(wait(), opened.recv())
        .await
        .expect("the plan should report an open PR");
    assert_eq!(seen.as_deref(), Some(step));
}

fn logged_check(dir: &Path, is_changed: &str, always_fails: bool) -> String {
    let path = dir.join("local-check.cjs");
    let log = serde_json::to_string(&dir.join("check-runs.txt")).unwrap();
    fs::write(
        &path,
        format!(
            "const fs = require('node:fs');
const changed = {is_changed};
fs.appendFileSync({log}, (changed ? 'changed' : 'baseline') + String.fromCharCode(10));
if (changed || {always_fails}) {{
    console.log('Checking the project');
    console.error(changed ? 'error: changed checkout' : 'error: worker setup');
    console.error('a'.repeat(5000));
    process.exitCode = 1;
}}"
        ),
    )
    .unwrap();
    format!(r#"node "{}""#, path.display())
}

async fn run_chain(gh: &Path, merge_first: bool, check: Option<PlanCheck>) {
    let temp = tempfile::tempdir().unwrap();
    let (origin, seed, clone) = local_clones(temp.path());
    let initial = git(&clone, &["rev-parse", "HEAD"]);
    let check_log = temp.path().join("check-runs.txt");
    let checks = check.map_or_else(Default::default, |case| {
        let command = logged_check(
            temp.path(),
            "fs.existsSync('pause.txt')",
            case == PlanCheck::BothFail,
        );
        [("local-check".to_owned(), command)].into()
    });
    let model = Arc::new(ChainedFeatures::default());
    let mut worker = AgentConfig::new("worker", SecretKey::generate());
    worker.network = Network::Local;
    worker.worktrees_dir = temp.path().join("worktrees");
    worker.executor = Some(model.clone());
    let share = worker
        .shares
        .add_with("app", &clone, Access::Full, checks, true)
        .unwrap();
    let (pulls, _) = test_pulls(temp.path(), share, Case::Clean);
    worker.pulls = Some(pulls.clone());
    worker.shares.set_pull_requests("app", true, false).unwrap();
    let mut boss = AgentConfig::new("boss", SecretKey::generate());
    boss.network = Network::Local;
    worker.trust.allow(TrustedPeer {
        name: "boss".into(),
        id: boss.secret_key.public(),
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::Full,
        shares: vec!["app".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    });
    boss.trust.allow(TrustedPeer {
        name: "worker".into(),
        id: worker.secret_key.public(),
        addrs: Default::default(),
        can_delegate: false,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 0,
        access: Access::ReadOnly,
        shares: Vec::new(),
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    });
    let answer = pull_reply("OPEN", "UNKNOWN", &initial, &initial);
    fs::write(gh.join("answer.json"), answer.to_string()).unwrap();
    let url = answer["data"]["repository"]["pullRequests"]["nodes"][0]["url"]
        .as_str()
        .unwrap();
    fs::write(gh.join("create-url.txt"), url).unwrap();
    let (worker, _worker_events) = Box::pin(Agent::bind(worker)).await.unwrap();
    let (boss, _boss_events) = Box::pin(Agent::bind(boss)).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    wait_for(Case::Clean, "the peer handshake", || {
        !boss.peers().is_empty() && !worker.peers().is_empty()
    })
    .await;

    let verify = if check.is_some() {
        "verify=local-check attempts=2 "
    } else {
        ""
    };
    let plan = Plan::parse(&format!(
        "add-pause @worker:app {verify}Add pause
review after add-pause approve @me Sign off on pause
open-pr after review pr @worker:app reviewers=none update=off comments=off ci=off
control after open-pr @worker:app Add control
review-control after control approve @me Sign off on control
open-pr-control after review-control pr @worker:app reviewers=none update=off comments=off ci=off"
    ))
    .unwrap();
    let signer = {
        let boss = boss.clone();
        tokio::spawn(async move {
            loop {
                for approval in boss.approvals() {
                    boss.answer_approval(approval.id, true, "Looks good")
                        .await
                        .unwrap();
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
    };
    let (opened, mut opened_steps) = mpsc::unbounded_channel();
    let run = {
        let boss = boss.clone();
        tokio::spawn(async move {
            let mut control_progress = Vec::new();
            let mut reported_open = HashSet::new();
            let states = run_plan(&boss, &SquadStore::default(), &plan, |step, state| {
                if let StepState::Running {
                    progress: Some(progress),
                    ..
                } = state
                {
                    if progress.phase == Phase::PullRequest
                        && progress.text.contains("is open")
                        && reported_open.insert(step.to_owned())
                    {
                        let _ = opened.send(step.to_owned());
                    }
                    if matches!(step, "control" | "add-pause") {
                        control_progress.push(progress.text.clone());
                    }
                }
            })
            .await;
            (states, control_progress)
        })
    };

    if check == Some(PlanCheck::Regression) {
        let (states, _) = timeout(wait(), run).await.unwrap().unwrap();
        signer.abort();
        assert!(
            matches!(&states["add-pause"], StepState::Failed { error, .. }
                if error.contains("local-check passes on this worker without the change")),
            "{states:?}"
        );
        assert!(matches!(states["open-pr"], StepState::Skipped { .. }));
        assert!(!gh.join("created-branches.txt").exists());
        assert_eq!(model.calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            fs::read_to_string(&check_log)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            ["changed", "baseline", "changed"]
        );
        assert_eq!(git(&clone, &["worktree", "list"]).lines().count(), 1);
        boss.shutdown().await;
        worker.shutdown().await;
        return;
    }

    wait_for_chain_pr(&mut opened_steps, "open-pr").await;
    wait_for(Case::Clean, "the first open PR to be polled", || {
        pulls.polled.load(Ordering::SeqCst) > 0
    })
    .await;
    let branches = created_branches(gh);
    assert_eq!(branches.len(), 1);
    let first = &branches[0];
    assert_eq!(
        bare_git(&origin, &["diff", "--name-only", "main", first]),
        "pause.txt"
    );
    assert_eq!(
        model.calls.load(Ordering::SeqCst),
        1,
        "control ran before the merge"
    );
    assert!(!run.is_finished());

    let signed = bare_git(&origin, &["rev-parse", first]);
    let merged = if merge_first {
        // The worker has just fetched main without the merge. Its next task must fetch
        // again, even if the cached fetch would still be fresh.
        git(&clone, &["fetch", "-q", "origin", "main"]);
        git(&seed, &["fetch", "-q", "origin", first]);
        git(
            &seed,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@test",
                "merge",
                "--no-ff",
                "-qm",
                "Merge pause",
                "FETCH_HEAD",
            ],
        );
        git(&seed, &["push", "-q", "origin", "main"]);
        let merged = git(&seed, &["rev-parse", "HEAD"]);
        assert_ne!(signed, merged);
        assert_eq!(git(&clone, &["rev-parse", "HEAD"]), initial);
        reply(gh, "MERGED", "UNKNOWN", &merged, &signed);
        wait_for(Case::Clean, "control to start", || {
            model.control_base.lock().unwrap().is_some() || run.is_finished()
        })
        .await;
        assert_eq!(
            model.control_base.lock().unwrap().as_deref(),
            Some(merged.as_str())
        );

        // Switch the fake to the second PR before its branch is ready to open.
        let second_url = format!("{}8", url.strip_suffix('7').unwrap());
        fs::write(gh.join("create-url.txt"), second_url).unwrap();
        reply(gh, "OPEN", "UNKNOWN", &merged, &merged);
        model.finish_control.notify_one();
        wait_for_chain_pr(&mut opened_steps, "open-pr-control").await;
        let branches = created_branches(gh);
        assert_eq!(branches.len(), 2);
        let second = &branches[1];
        assert_eq!(
            bare_git(&origin, &["show", "-s", "--format=%P", second]),
            merged
        );
        assert_eq!(
            bare_git(&origin, &["diff", "--name-only", "main", second]),
            "control.txt"
        );
        let head = bare_git(&origin, &["rev-parse", second]);
        reply(gh, "MERGED", "UNKNOWN", &merged, &head);
        Some(merged)
    } else {
        reply(gh, "CLOSED", "UNKNOWN", &initial, &signed);
        None
    };

    let (states, progress) = timeout(wait(), run).await.unwrap().unwrap();
    signer.abort();
    if check == Some(PlanCheck::BothFail) {
        let StepState::Done {
            evidence: Some(evidence),
            output,
            verified: true,
            ..
        } = &states["add-pause"]
        else {
            panic!("{:?}", states["add-pause"]);
        };
        assert_eq!(evidence.attempts, 1);
        assert!(!evidence.checks[0].passed && evidence.checks[0].fails_without_change);
        assert!(
            output.contains(concat!(
                "local-check fails on this worker without the change too: error: worker setup; ",
                "the pull request's CI checks it"
            )),
            "{output}"
        );
        // The step's result on the plan card warns with the reason, as the run report does.
        let warning = output
            .lines()
            .find(|line| line.starts_with("- ⚠️ `local-check`: failed (exit 1, "))
            .unwrap_or_else(|| panic!("{output}"));
        assert!(
            warning.ends_with(
                "s); it fails on this worker without the change too, so the pull request's CI decides"
            ),
            "{warning}"
        );
        assert!(
            progress.iter().any(|text| {
                text.contains("checking whether local-check fails without the change")
            }),
            "{progress:?}"
        );
        assert_eq!(
            fs::read_to_string(&check_log)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            ["changed", "baseline"]
        );
        assert_eq!(git(&clone, &["worktree", "list"]).lines().count(), 1);
    }
    if let Some(merged) = merged {
        assert!(
            states.values().all(|s| matches!(s, StepState::Done { .. })),
            "{states:?}"
        );
        let short = git(&seed, &["rev-parse", "--short", &merged]);
        assert!(
            progress.iter().any(|text| {
                text.starts_with("updated folder 'app' to its repository's latest commit ")
                    && text.contains(&short)
            }),
            "{progress:?}"
        );
    } else {
        assert!(matches!(
            &states["open-pr"],
            StepState::Failed { error, .. } if error.contains("closed without being merged")
        ));
        for id in ["control", "review-control", "open-pr-control"] {
            assert!(
                matches!(states[id], StepState::Skipped { .. }),
                "{id}: {:?}",
                states[id]
            );
        }
        assert_eq!(model.calls.load(Ordering::SeqCst), 1);
        assert_eq!(created_branches(gh), branches);
    }
    boss.shutdown().await;
    worker.shutdown().await;
}

fn local_clones(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let origin = root.join("origin");
    let seed = root.join("seed");
    let clone = root.join("clone");
    git(
        root,
        &[
            "init",
            "-q",
            "--bare",
            "--initial-branch=main",
            origin.to_str().unwrap(),
        ],
    );
    git(
        root,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            seed.to_str().unwrap(),
        ],
    );
    git(&seed, &["config", "core.autocrlf", "false"]);
    commit(
        &seed,
        "README.md",
        &readme_with("original", "last"),
        "initial",
    );
    git(&seed, &["push", "-q", "origin", "main"]);
    git(
        root,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    git(&clone, &["config", "core.autocrlf", "false"]);
    (origin, seed, clone)
}

fn test_pulls(home: &Path, share: &Share, case: Case) -> (Arc<FastPulls>, PathBuf) {
    let mut profile = Profile::open_in(home, "worker").unwrap();
    profile.config.github = Some(GithubAuth::Gh {
        user: "worker".into(),
        host: "github.com".into(),
    });
    profile.save().unwrap();
    RepoStore {
        repos: vec![Repo {
            name: share.name.clone(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: share.path.clone(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    let repos_path = profile.repos_path();
    let pulls = Arc::new(FastPulls {
        inner: ProfilePulls::new(profile),
        case,
        polled: AtomicUsize::new(0),
        commented: AtomicUsize::new(0),
    });
    (pulls, repos_path)
}

async fn run_case(gh: &Path, case: Case) {
    let temp = tempfile::tempdir().unwrap();
    let (origin, seed, clone) = local_clones(temp.path());
    if case.review_conflicts() {
        // The branch's every push, to count them (#2973).
        bare_git(&origin, &["config", "core.logAllRefUpdates", "always"]);
    }
    if case == Case::Claims {
        fs::create_dir_all(seed.join("evidence")).unwrap();
        commit(
            &seed,
            "evidence/claims.json",
            &claims_with(&[("AC-1", "the first claim")]),
            "Add claims",
        );
        git(&seed, &["push", "-q", "origin", "main"]);
        git(&clone, &["pull", "-q", "--ff-only", "origin", "main"]);
    }
    if case.checks_in_ci() {
        fs::create_dir_all(seed.join(".proofkin")).unwrap();
        commit(
            &seed,
            ".proofkin/plan-conventions.md",
            "---\nchecks: ci\n---\n",
            "Add plan conventions",
        );
        git(&seed, &["push", "-q", "origin", "main"]);
        git(&clone, &["pull", "-q", "--ff-only", "origin", "main"]);
    }
    let initial = git(&clone, &["rev-parse", "HEAD"]);
    let logged_ci_check;
    let logged_suite;
    let lint = if cfg!(windows) {
        r#"findstr /c:"both intents" README.md"#
    } else {
        "grep -F 'both intents' README.md"
    };
    let check = match case {
        Case::ReviewBaseline => WORKER_FAILURE,
        // The suite: it fails, and logs that it ran, if it runs.
        Case::LintsOnly => {
            logged_suite = logged_check(temp.path(), "true", true);
            logged_suite.as_str()
        }
        Case::CiBaseline => {
            logged_ci_check = logged_check(
                temp.path(),
                "fs.readFileSync('README.md', 'utf8').startsWith('both intents')",
                true,
            );
            logged_ci_check.as_str()
        }
        Case::FixCommit | Case::FixFails | Case::OutsideFails => concat!(
            r#"node -e "const fs = require('fs');"#,
            "const lines = function (path) { return fs.existsSync(path) ? ",
            "fs.readFileSync(path, 'utf8').split(String.fromCharCode(10))",
            ".map(function (line) { return line.trim(); }) : []; };",
            "const helper = lines('helper.txt');",
            "const missing = lines('share.txt').filter(function (field) { ",
            "return field && !helper.includes(field); });",
            "if (!fs.readFileSync('README.md', 'utf8').startsWith('both intents') ",
            r#"|| missing.length) process.exitCode = 1;""#,
        ),
        Case::ReviewRegression if cfg!(windows) => r#"findstr /c:"ours" README.md"#,
        Case::ReviewRegression => "grep -F 'ours' README.md",
        Case::ReviewMainMoves
        | Case::ReviewMainConflicts
        | Case::ReviewMainConflictsFails
        | Case::ReviewMainConflictsUnchecked
        | Case::ReviewMainConflictsOutside
        | Case::ReviewMainConflictsSignedOut
            if cfg!(windows) =>
        {
            r#"findstr /c:"review fixed" README.md"#
        }
        Case::ReviewMainMoves
        | Case::ReviewMainConflicts
        | Case::ReviewMainConflictsFails
        | Case::ReviewMainConflictsUnchecked
        | Case::ReviewMainConflictsOutside
        | Case::ReviewMainConflictsSignedOut => "grep -F 'review fixed' README.md",
        Case::CheckTimeout | Case::ManualRetry | Case::RetryProgress | Case::ResumeStopped => {
            concat!(
                r#"node -e "const text = require('fs').readFileSync('README.md', 'utf8');"#,
                "if (text.startsWith('slow-check')) setTimeout(() => {}, 60000);",
                "else if (text.startsWith('broken-')) {",
                "const line = text.split(String.fromCharCode(10))[0].trim();",
                "console.log('  TEST FAILED            ' + line.slice(7));",
                "process.exitCode = 1;",
                r#"} else if (!text.startsWith('both intents')) process.exitCode = 1;""#,
            )
        }
        _ if cfg!(windows) => r#"findstr /c:"both intents" README.md"#,
        _ => "grep -F 'both intents' README.md",
    };
    // `fmt` and `clippy` beside the suite, which a conflict round then leaves to CI.
    let lints: &[&str] = if case == Case::LintsOnly {
        &["fmt", "clippy"]
    } else {
        &[]
    };
    let wt = Worktree::create(&clone, &temp.path().join("worktrees"), BRANCH)
        .await
        .unwrap();
    fs::write(wt.path.join("README.md"), readme_with("ours", "last")).unwrap();
    if case.fixes_merge() || case == Case::OutsideGuard {
        fs::write(wt.path.join("helper.txt"), "name\n").unwrap();
    }
    if case == Case::Claims {
        fs::write(
            wt.path.join("evidence/claims.json"),
            claims_with(&[
                ("AC-1", "the first claim"),
                ("AC-2", "the pull request's claim"),
            ]),
        )
        .unwrap();
    }
    let (worked, patch) = wt.commit("Signed work").await.unwrap();
    // The branch has an open PR before GitHub starts reporting conflicts. Start from it,
    // so the fake GitHub CLI only needs to accept stdin JSON, not multiline argv on Windows.
    git(&clone, &["push", "-q", "origin", BRANCH]);
    let signed = worked.commit.as_ref().unwrap().clone();
    let home = temp.path().join("home");
    let mut boss_profile = Profile::open_in(&home.join("profiles"), "boss").unwrap();
    if case.stops_after_opening() {
        boss_profile.config.github = Some(GithubAuth::Gh {
            user: "boss-gh".into(),
            host: "github.com".into(),
        });
        boss_profile.config.plan_merge = if case == Case::BossOwner {
            PlanMerge::Owner
        } else {
            PlanMerge::Auto
        };
        boss_profile.save().unwrap();
    }
    let boss_key = boss_profile.identity().unwrap();
    let worker_key = SecretKey::generate();
    let mut record = Evidence::new(
        EvidenceKind::Task,
        "worker",
        worker_key.public(),
        boss_key.public(),
        1,
    );
    record.git = Some(worked);
    record.provider = Some(Provider::Copilot);
    if case != Case::OutsideGuard {
        record.checks.push(CheckResult {
            name: CHECK.into(),
            command: check.into(),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1,
            output: String::new(),
            cost: None,
        });
    }
    for name in lints {
        record.checks.push(CheckResult {
            name: (*name).into(),
            command: lint.into(),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1,
            output: String::new(),
            cost: None,
        });
    }
    let record = record.sign("Signed work", &worker_key);
    let note = serde_json::to_string(&record).unwrap();
    wt.note(&signed, &note).await.unwrap();
    drop(wt);

    let resolver = Arc::new(Resolver {
        // A paused step resolves as Resolved does once it is resumed.
        case: if case == Case::Paused {
            Case::Resolved
        } else {
            case
        },
        gh: gh.to_owned(),
        calls: AtomicUsize::new(0),
        finish_ci: Notify::new(),
        main: (matches!(case, Case::ReviewMainMoves | Case::CiMainMoves)
            || case.review_conflicts())
        .then(|| seed.clone()),
    });
    let mut worker = AgentConfig::new("worker", worker_key);
    worker.network = Network::Local;
    worker.worktrees_dir = temp.path().join("maintenance");
    if !matches!(case, Case::NoModel | Case::Clean | Case::Claims) {
        worker.executor = Some(resolver.clone());
    }
    let mut checks: std::collections::BTreeMap<String, String> =
        [(CHECK.to_owned(), check.to_owned())].into();
    for name in lints {
        checks.insert((*name).to_owned(), lint.to_owned());
    }
    let share = worker
        .shares
        .add_with("app", &clone, Access::Full, checks, true)
        .unwrap();
    let (pulls, repos_path) = test_pulls(&home, share, case);
    worker.pulls = Some(pulls.clone());
    let keeps_receipts = matches!(
        case,
        Case::ManualRetry | Case::RetryProgress | Case::ResumeStopped
    );
    worker.repos_path = (case.stops_after_opening() || keeps_receipts).then_some(repos_path);
    worker
        .shares
        .set_pull_requests("app", true, case.fixes_ci())
        .unwrap();
    worker.trust.allow(TrustedPeer {
        name: "requester-alias".into(),
        id: boss_key.public(),
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::Full,
        shares: vec!["app".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    });
    let mut boss = AgentConfig::new("boss", boss_key);
    boss.network = Network::Local;
    boss.pull_retries = Some(boss_profile.clone());
    boss.task_ids = Some(boss_profile.task_ids_path());
    boss.trust.allow(TrustedPeer {
        name: "worker".into(),
        id: worker.secret_key.public(),
        addrs: Default::default(),
        can_delegate: false,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 0,
        access: Access::ReadOnly,
        shares: Vec::new(),
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    });

    let replacement_key = (case.takeover()
        || matches!(
            case,
            Case::WrongSavedRepo
                | Case::LegacyReceipt
                | Case::MovedRound
                | Case::MovedAgain
                | Case::Unmovable
                | Case::MovedDropped
                | Case::QueuedRound
        ))
    .then(SecretKey::generate);
    if let Some(key) = &replacement_key {
        let mut allowed = boss.trust.get(&worker.secret_key.public()).unwrap().clone();
        allowed.id = key.public();
        allowed.name = "replacement".into();
        boss.trust.allow(allowed);
    }
    // The peer a step that moved to the replacement moves to next (#1519), or a member of the
    // step's squad the boss paused, which the step doesn't move to for a queued round (#1670).
    let second_key = matches!(case, Case::MovedAgain | Case::QueuedRound).then(SecretKey::generate);
    if let Some(key) = &second_key {
        let mut allowed = boss.trust.get(&worker.secret_key.public()).unwrap().clone();
        allowed.id = key.public();
        allowed.name = if case == Case::QueuedRound {
            "paused"
        } else {
            "replacement2"
        }
        .into();
        allowed.paused = case == Case::QueuedRound;
        boss.trust.allow(allowed);
    }
    // A step whose peer dropped stays on it while the boss waits, for its owner to move (#1519).
    if case.stops_after_opening() && case != Case::MovedDropped {
        boss.step_task_grace = Duration::from_secs(2);
    }
    fs::write(gh.join("calls.jsonl"), "").unwrap();
    fs::write(gh.join("statuses.jsonl"), "").unwrap();
    if case == Case::StatusRefused {
        fs::write(gh.join("refuse-status"), "").unwrap();
    }
    if case.fixes_ci() {
        let mut unopened = pull_reply("OPEN", "UNKNOWN", &initial, &signed);
        unopened["data"]["repository"]["pullRequests"]["nodes"] = json!([]);
        fs::write(gh.join("answer.json"), unopened.to_string()).unwrap();
    } else if case.reviews() {
        reply_with_review(gh, &initial, &signed);
    } else {
        reply(gh, "OPEN", "UNKNOWN", &initial, &signed);
    }
    let (worker, _worker_events) = Box::pin(Agent::bind(worker)).await.unwrap();
    let (boss, _boss_events) = Box::pin(Agent::bind(boss)).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    wait_for(case, "the peer handshake", || {
        !boss.peers().is_empty() && !worker.peers().is_empty()
    })
    .await;
    if case.stops_after_opening() {
        StoppedPull {
            gh,
            case,
            origin: &origin,
            other_clone: &seed,
            initial: &initial,
            signed: &signed,
            check,
            profile: &boss_profile,
            boss: &boss,
        }
        .run(worker, record, patch, replacement_key, second_key)
        .await;
        boss.shutdown().await;
        return;
    }
    let mut task = LlmTask::new(Provider::Copilot, "Open the pull request").in_share("app");
    task.pull_request = Some(Box::new(PullRequestAsk {
        branch: BRANCH.into(),
        commit: signed.clone(),
        title: "Signed work".into(),
        signoffs: Vec::new(),
        reviewers: Vec::new(),
        update_off: case == Case::Off,
        comments_off: !case.reviews(),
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
    }));
    let original_ask = task.clone();
    let pending = boss
        .send_task(
            worker.id(),
            task,
            Some(Origin {
                run: keeps_receipts.then(|| RUN.to_owned()),
                plan: None,
                step: Some("ship".into()),
                task: None,
                repair: None,
            }),
        )
        .unwrap();
    let (pause, paused) = tokio::sync::watch::channel(false);
    let pending = if matches!(case, Case::Paused | Case::PausedRound) {
        pending.pause_with(paused)
    } else {
        pending
    };
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let task = tokio::spawn({
        let seen = seen.clone();
        async move {
            let mut progress = Vec::new();
            let done = pending
                .finish(|p| {
                    seen.lock().unwrap().push(p.text.clone());
                    progress.push(p);
                })
                .await
                .unwrap();
            (done, progress)
        }
    });
    let polled = || pulls.polled.load(Ordering::SeqCst);
    let commented = || pulls.commented.load(Ordering::SeqCst);
    if case.reviews() {
        wait_for(case, "the review round's comment", || commented() > 0).await;
        let mut head = bare_git(&origin, &["rev-parse", BRANCH]);
        let summary = comments(gh).join(" ");
        let calls = fs::read_to_string(gh.join("calls.jsonl")).unwrap();
        // The branch's pushes after the one that opened the pull request, newest first.
        let pushes = || {
            let log = bare_git(
                &origin,
                &[
                    "reflog",
                    "show",
                    "--format=%H",
                    &format!("refs/heads/{BRANCH}"),
                ],
            );
            let mut pushes: Vec<String> = log.lines().map(str::to_owned).collect();
            assert_eq!(pushes.pop().as_ref(), Some(&signed), "{log}");
            pushes
        };
        let signed_out = case == Case::ReviewMainConflictsSignedOut;
        if case == Case::ReviewMainConflicts || signed_out {
            // The fix, with main's conflicting commit merged in and resolved by the round's
            // model right before the round's only push (#2973).
            let main = git(&seed, &["rev-parse", "HEAD"]);
            let parents = bare_git(&origin, &["show", "-s", "--format=%P", &head]);
            let fix = parents.split(' ').next().unwrap().to_owned();
            assert_eq!(parents, format!("{fix} {main}"), "{summary}");
            assert_eq!(
                bare_git(&origin, &["show", "-s", "--format=%P", &fix]),
                signed
            );
            assert_eq!(
                bare_git(&origin, &["show", &format!("{head}:README.md")]),
                readme_with(REVIEW_AND_MAIN, "last").trim_end()
            );
            let short: String = main.chars().take(7).collect();
            assert!(
                summary.contains(&format!(
                    "Merged main at `{short}` right before the push, after resolving its \
                     conflicts in `README.md`."
                )),
                "{summary}"
            );
            assert!(summary.contains("1 fixed, 0 declined"), "{summary}");
            assert_eq!(comments(gh).len(), 1, "{summary}");
            // A failed sign-in repeats only the resolution, not the review fix (#4476).
            let runs = if signed_out { 3 } else { 2 };
            assert_eq!(resolver.calls.load(Ordering::SeqCst), runs);
            assert_eq!(pushes(), [head.clone()]);
        } else if case.review_conflicts() {
            // The fix alone: the push leaves main out and says why (#2973).
            let main = git(&seed, &["rev-parse", "HEAD"]);
            assert_eq!(
                bare_git(&origin, &["show", "-s", "--format=%P", &head]),
                signed,
                "{summary}"
            );
            assert!(
                bare_git(&origin, &["show", &format!("{head}:README.md")])
                    .starts_with("review fixed")
            );
            let short: String = main.chars().take(7).collect();
            // Why, and the model's runs by then: the late merge's, after the review fix's.
            let (why, tried) = match case {
                Case::ReviewMainConflictsUnchecked => (
                    vec![format!(
                        "With them resolved, `{CHECK}` failed on this worker."
                    )],
                    2,
                ),
                Case::ReviewMainConflictsOutside => (
                    vec![
                        "The model's resolution also changed `from-main.txt`, outside the \
                         conflicts."
                            .to_owned(),
                    ],
                    2,
                ),
                _ => (
                    vec![
                        "This round couldn't resolve them: ".to_owned(),
                        "the model crashed".to_owned(),
                    ],
                    3,
                ),
            };
            for want in [
                vec![format!(
                    "main moved on to `{short}`, and merging it conflicts in `README.md`."
                )],
                why,
                vec![
                    "The push leaves it out, and the step's conflict round merges it next."
                        .to_owned(),
                    "1 fixed, 0 declined".to_owned(),
                ],
            ]
            .concat()
            {
                assert!(summary.contains(&want), "missing {want:?} in {summary}");
            }
            assert_eq!(resolver.calls.load(Ordering::SeqCst), tried);
            assert_eq!(pushes(), [head.clone()]);
            // GitHub reports the conflict: the step's conflict round merges main next.
            reply(gh, "OPEN", "CONFLICTING", &main, &head);
            wait_for(case, "the conflict round's comment", || commented() > 1).await;
            let merged = bare_git(&origin, &["rev-parse", BRANCH]);
            assert_eq!(
                bare_git(&origin, &["show", "-s", "--format=%P", &merged]),
                format!("{head} {main}")
            );
            assert_eq!(
                bare_git(&origin, &["show", &format!("{merged}:README.md")]),
                readme_with(REVIEW_AND_MAIN, "last").trim_end()
            );
            let posted = comments(gh);
            assert!(
                posted[1].contains(&format!("main at `{main}`"))
                    && posted[1].contains("after resolving `README.md`"),
                "{posted:?}"
            );
            assert_eq!(resolver.calls.load(Ordering::SeqCst), tried + 1);
            assert_eq!(pushes(), [merged.clone(), head.clone()]);
            head = merged;
        } else if case == Case::ReviewMainMoves {
            // The fix, with main as it was once the model was done merged in right before the
            // push (#2804).
            let main = git(&seed, &["rev-parse", "HEAD"]);
            let parents = bare_git(&origin, &["show", "-s", "--format=%P", &head]);
            let fix = parents.split(' ').next().unwrap().to_owned();
            assert_eq!(parents, format!("{fix} {main}"), "{summary}");
            assert_eq!(
                bare_git(&origin, &["show", "-s", "--format=%P", &fix]),
                signed
            );
            assert!(
                bare_git(&origin, &["show", &format!("{head}:README.md")])
                    .starts_with("review fixed")
            );
            let short: String = main.chars().take(7).collect();
            assert!(
                summary.contains(&format!("Merged main at `{short}` right before the push.")),
                "{summary}"
            );
            assert!(summary.contains("1 fixed, 0 declined"), "{summary}");
            assert_eq!(resolver.calls.load(Ordering::SeqCst), 1);
        } else if case == Case::ReviewBaseline {
            assert_ne!(head, signed, "the review fix was not pushed");
            assert_eq!(
                bare_git(&origin, &["show", "-s", "--format=%P", &head]),
                signed
            );
            assert!(
                bare_git(&origin, &["show", &format!("{head}:README.md")])
                    .starts_with("review fixed")
            );
            assert!(summary.contains("1 fixed, 0 declined"), "{summary}");
            assert!(summary.contains(DEFERRED_CHECK), "{summary}");
            assert!(calls.contains("Fixed in"), "{calls}");
            assert!(calls.contains("resolveReviewThread"), "{calls}");
            assert_eq!(resolver.calls.load(Ordering::SeqCst), 1);
        } else {
            assert_eq!(head, signed, "the regression was pushed");
            assert!(
                summary.contains("review comments need a person: checks failed"),
                "{summary}"
            );
            assert!(
                summary.contains("both-intents passes on this worker without the change"),
                "{summary}"
            );
            assert!(
                !calls.contains("addPullRequestReviewThreadReply"),
                "{calls}"
            );
            assert_eq!(resolver.calls.load(Ordering::SeqCst), 2);
        }
        reply(gh, "MERGED", "MERGEABLE", &initial, &head);
        let (done, progress) = timeout(wait(), task).await.unwrap().unwrap();
        assert!(done.ok, "{}", done.output);
        let checked = if case.review_conflicts() {
            "before the push: resolving conflicts in `README.md`"
        } else if case == Case::ReviewMainMoves {
            "before the push: checking the merge"
        } else {
            "checking whether both-intents fails without the change"
        };
        assert!(progress.iter().any(|p| p.text.contains(checked)));
        if signed_out {
            let waits = |p: &proofkin::protocol::Progress| {
                p.sign_in.as_ref().is_some_and(|sign_in| sign_in.failed)
                    && p.text.contains("goes on with its checked work")
            };
            assert!(progress.iter().any(waits), "its card says it waits");
        }
        if case == Case::ReviewMainConflicts || signed_out {
            // Its one push is the only one: CI ran once.
            assert_eq!(pushes(), [head.clone()]);
        }
        assert_eq!(git(&clone, &["worktree", "list"]).lines().count(), 1);
        boss.shutdown().await;
        worker.shutdown().await;
        return;
    }
    if case.fixes_ci() {
        let load_is = |running, waiting| {
            boss.peers()
                .first()
                .and_then(|peer| peer.load)
                .is_some_and(|load| {
                    load.running == running && load.queued == 0 && load.waiting == waiting
                })
        };
        let owner = WaitCounts {
            owner: 1,
            ..WaitCounts::default()
        };
        let github = WaitCounts {
            github: 1,
            ..WaitCounts::default()
        };
        wait_for(case, "the owner's request and its wait count", || {
            !worker.approvals().is_empty() && load_is(0, owner)
        })
        .await;
        let approval = worker.approvals().pop().unwrap();
        // A matching PR appeared while the owner was deciding. Opening reuses it.
        reply_with_checks(gh, &initial, &signed, "PENDING");
        worker.answer_approval(approval.id, true, "").await.unwrap();
        wait_for(case, "the PR to wait on GitHub's pending checks", || {
            polled() >= 2 && load_is(0, github)
        })
        .await;

        reply_with_checks(gh, &initial, &signed, "FAILURE");
        wait_for(
            case,
            "a CI fix holding a slot without counting as a wait",
            || resolver.calls.load(Ordering::SeqCst) == 1 && load_is(1, WaitCounts::default()),
        )
        .await;
        resolver.finish_ci.notify_one();
        wait_for(case, "the CI round's report", || {
            commented() > 0 && (case == Case::CiBaseline || load_is(0, github))
        })
        .await;
        let head = bare_git(&origin, &["rev-parse", BRANCH]);
        if case == Case::CiBaseline {
            assert_eq!(head, signed, "the unverified CI fix was pushed");
            let summary = comments(gh).join(" ");
            assert!(summary.starts_with("CI needs a person:"), "{summary}");
            assert!(summary.contains("checks failed: both-intents"), "{summary}");
            assert!(
                summary.contains(
                    "both-intents fails on this worker without the change too: error: worker setup"
                ),
                "{summary}"
            );
            assert_eq!(resolver.calls.load(Ordering::SeqCst), 2);
            assert_eq!(
                fs::read_to_string(temp.path().join("check-runs.txt"))
                    .unwrap()
                    .lines()
                    .collect::<Vec<_>>(),
                ["changed", "baseline", "changed"]
            );
        } else {
            assert_ne!(head, signed, "the CI fix was not pushed");
        }
        if case == Case::CiMainMoves {
            // As for a review round (#2804).
            let main = git(&seed, &["rev-parse", "HEAD"]);
            let parents = bare_git(&origin, &["show", "-s", "--format=%P", &head]);
            let fix = parents.split(' ').next().unwrap().to_owned();
            let summary = comments(gh).join(" ");
            assert_eq!(parents, format!("{fix} {main}"), "{summary}");
            assert_eq!(
                bare_git(&origin, &["show", "-s", "--format=%P", &fix]),
                signed
            );
            let short: String = main.chars().take(7).collect();
            assert!(
                summary.contains(&format!("Merged main at `{short}` right before the push.")),
                "{summary}"
            );
        }

        reply(gh, "MERGED", "MERGEABLE", &initial, &head);
        let (done, progress) = timeout(wait(), task).await.unwrap().unwrap();
        assert!(done.ok, "{}", done.output);
        if case == Case::CiMainMoves {
            // The round's fact names the merge its push published, and its check by the digest
            // of its name.
            let fact = progress.iter().find_map(|p| p.lesson_fact.as_deref());
            let fact = fact.expect("the pushed fix's fact");
            assert_eq!(fact.merge, head);
            let fix = bare_git(&origin, &["rev-parse", &format!("{head}^1")]);
            assert_eq!(fact.commit, fix);
            let check = proofkin::evidence::sha256_hex(CHECK.as_bytes());
            assert_eq!(fact.checks, [check]);
        }
        assert!(
            progress
                .iter()
                .any(|p| p.text.contains("waiting for GitHub checks to pass"))
        );
        wait_for(case, "the merged PR to leave the load", || {
            load_is(0, WaitCounts::default())
        })
        .await;
        boss.shutdown().await;
        worker.shutdown().await;
        return;
    }
    wait_for(case, "the open PR to be polled", || {
        polled() >= 2 || task.is_finished()
    })
    .await;
    if task.is_finished() {
        let (done, _) = task.await.unwrap();
        panic!(
            "{case:?}: the PR step stopped before polling: {}",
            done.output
        );
    }
    assert_eq!(bare_git(&origin, &["rev-parse", BRANCH]), signed);
    assert_eq!(commented(), 0, "UNKNOWN is not CONFLICTING");

    let main = if matches!(case, Case::Clean | Case::Claims) {
        readme_with("original", "new last")
    } else {
        readme_with("theirs", "last")
    };
    commit(&seed, "README.md", &main, "Base moves");
    let main_claims = claims_with(&[("AC-1", "the first claim"), ("AC-2", "main's claim")]);
    if case == Case::Claims {
        commit(&seed, "evidence/claims.json", &main_claims, "Main's claim");
    }
    if case.fixes_merge() {
        commit(&seed, "share.txt", "name\nci_checks\n", "Add a field");
    }
    git(&seed, &["push", "-q", "origin", "main"]);
    if case == Case::Retargeted {
        git(&seed, &["push", "-q", "origin", "main:refs/heads/release"]);
    }
    let base = git(&seed, &["rev-parse", "HEAD"]);
    if case == Case::Rewritten {
        git(&seed, &["switch", "-q", "--detach", &initial]);
        commit(
            &seed,
            "README.md",
            &readme_with("other work", "last"),
            "Replace signed work",
        );
        git(
            &seed,
            &[
                "push",
                "-q",
                "--force",
                "origin",
                &format!("HEAD:refs/heads/{BRANCH}"),
            ],
        );
        let rewritten = git(&seed, &["rev-parse", "HEAD"]);
        reply(gh, "OPEN", "CONFLICTING", &base, &rewritten);
        let after = polled();
        wait_for(case, "the rewritten branch to be polled", || {
            polled() >= after + 3
        })
        .await;
        assert!(!task.is_finished());
        assert_eq!(bare_git(&origin, &["rev-parse", BRANCH]), rewritten);
        assert_eq!(
            git(&clone, &["rev-parse", &format!("origin/{BRANCH}")]),
            rewritten
        );
        assert_eq!(git(&clone, &["rev-parse", BRANCH]), signed);
        assert!(comments(gh).is_empty());
        assert!(status_calls(gh).is_empty());
        assert_eq!(resolver.calls.load(Ordering::SeqCst), 0);

        reply(gh, "CLOSED", "UNKNOWN", &base, &rewritten);
        let (done, progress) = timeout(wait(), task).await.unwrap().unwrap();
        assert!(!done.ok && done.output.contains("closed without being merged"));
        assert!(progress.iter().any(|p| {
            p.phase == Phase::PullRequest
                && p.text
                    .contains("the branch no longer contains the signed work; waiting for a person")
        }));
        boss.shutdown().await;
        worker.shutdown().await;
        return;
    }
    let reported_base = if case == Case::StaleBase {
        &initial
    } else {
        &base
    };
    if case == Case::Paused {
        pause.send_replace(true);
        wait_for(case, "the step to say it is paused", || {
            seen.lock()
                .unwrap()
                .iter()
                .any(|text| text.contains("paused by the plan's owner"))
        })
        .await;
        reply(gh, "OPEN", "CONFLICTING", reported_base, &signed);
        let after = polled();
        wait_for(case, "three polls while paused", || polled() >= after + 3).await;
        assert_eq!(commented(), 0, "a paused step made a round");
        assert!(status_calls(gh).is_empty(), "a paused step set a status");
        assert_eq!(resolver.calls.load(Ordering::SeqCst), 0);
        assert_eq!(bare_git(&origin, &["rev-parse", BRANCH]), signed);
        assert!(!task.is_finished());
        pause.send_replace(false);
    }
    if case == Case::PausedRound {
        // Paused while its conflict round's model runs: the round stops, pushes and posts
        // nothing, and the step's progress says which round it dropped (#1309).
        reply(gh, "OPEN", "CONFLICTING", reported_base, &signed);
        wait_for(case, "the conflict round's model to start", || {
            ROUND_STARTED.load(Ordering::SeqCst)
        })
        .await;
        pause.send_replace(true);
        wait_for(case, "the round to stop", || {
            ROUND_DROPPED.load(Ordering::SeqCst)
        })
        .await;
        wait_for(case, "the step to say which round it stopped", || {
            seen.lock().unwrap().iter().any(|text| {
                text.contains(
                    "paused by the plan's owner: stopped its conflict update with main in \
                     progress and dropped what it changed and hadn't committed",
                )
            })
        })
        .await;
        let after = polled();
        wait_for(case, "three polls while paused", || polled() >= after + 3).await;
        assert_eq!(commented(), 0, "a stopped round commented");
        assert_eq!(
            resolver.calls.load(Ordering::SeqCst),
            1,
            "another round ran"
        );
        assert_eq!(bare_git(&origin, &["rev-parse", BRANCH]), signed);
        assert!(!task.is_finished());
        // Resumed, it goes on with a new round, which resolves the conflict below.
        pause.send_replace(false);
    }
    reply(gh, "OPEN", "CONFLICTING", reported_base, &signed);
    let should_comment = !matches!(case, Case::Off | Case::Retargeted);
    if should_comment {
        wait_for(case, "the maintenance comment", || commented() > 0).await;
    } else if case == Case::Retargeted {
        wait_for(case, "the model to start resolving", || {
            resolver.calls.load(Ordering::SeqCst) > 0
        })
        .await;
    }
    let after = polled();
    wait_for(case, "three more polls on the same base", || {
        polled() >= after + 3
    })
    .await;
    assert_eq!(
        commented(),
        usize::from(should_comment),
        "{case:?}: repeated the same base"
    );
    assert!(
        !task.is_finished(),
        "the PR step must keep waiting for a person"
    );

    let should_push = matches!(
        case,
        Case::Clean
            | Case::Resolved
            | Case::Paused
            | Case::PausedRound
            | Case::StaleBase
            | Case::StatusRefused
            | Case::CheckTimeout
            | Case::FixCommit
            | Case::Claims
            | Case::LintsOnly
    );
    let head = bare_git(&origin, &["rev-parse", BRANCH]);
    let posted = comments(gh);
    if should_comment {
        assert!(
            posted[0].contains(&format!("main at `{base}`")),
            "{posted:?}"
        );
    }
    let statuses = status_calls(gh);
    if case == Case::Off {
        assert!(statuses.is_empty());
    } else {
        let (original, pending) = statuses.first().expect("no pending status");
        assert_eq!(original, &signed);
        assert_eq!(pending["state"], "pending");
        let (commit, terminal) = statuses.last().expect("no terminal status");
        assert_eq!(commit, &head);
        assert_eq!(
            terminal["state"],
            if head == signed { "failure" } else { "success" }
        );
        let description = terminal["description"].as_str().unwrap();
        match case {
            Case::Clean => assert_eq!(description, "Merged main cleanly"),
            Case::Claims => assert_eq!(
                description,
                "Merged main; claims moved to a file of their own"
            ),
            Case::FixCommit => assert_eq!(
                description,
                format!("Merged main; {CHECK} passed after a fix commit")
            ),
            Case::LintsOnly => assert_eq!(description, "Merged main; fmt, clippy passed"),
            Case::Resolved
            | Case::Paused
            | Case::PausedRound
            | Case::StaleBase
            | Case::StatusRefused
            | Case::CheckTimeout => {
                assert_eq!(description, format!("Merged main; {CHECK} passed"));
            }
            Case::Retargeted => assert!(description.contains("out of date")),
            _ => {
                assert!(
                    description.starts_with("Merge needs a person:"),
                    "{description}"
                );
                assert!(description.contains("README.md"), "{description}");
                if matches!(
                    case,
                    Case::Markers | Case::RetryOnNewBase | Case::RetryOnNewHead
                ) {
                    assert!(description.contains("conflict markers"), "{description}");
                }
            }
        }
    }
    if should_push {
        assert_ne!(head, signed, "{posted:?}");
        assert_eq!(git(&clone, &["rev-parse", BRANCH]), head);
        // A fix commit is pushed with the merge it follows.
        let merge = if case == Case::FixCommit {
            assert_eq!(
                bare_git(&origin, &["show", "-s", "--format=%s", &head]),
                format!("Fix the merge of main into {BRANCH}")
            );
            assert_eq!(
                bare_git(&origin, &["show", &format!("{head}:helper.txt")]),
                "name\nci_checks"
            );
            assert!(
                posted[0].contains("checks failed: both-intents), so a fix commit follows it."),
                "{posted:?}"
            );
            assert!(
                posted[0].contains("changed: `helper.txt`. Reason: named the field main added"),
                "{posted:?}"
            );
            let merge = bare_git(&origin, &["rev-parse", &format!("{head}^1")]);
            assert_eq!(
                bare_git(&origin, &["show", "-s", "--format=%P", &head]),
                merge
            );
            // The merge commit holds the resolution, not the fix.
            assert_eq!(
                bare_git(&origin, &["show", &format!("{merge}:helper.txt")]),
                "name"
            );
            merge
        } else {
            head.clone()
        };
        assert_eq!(
            bare_git(&origin, &["show", "-s", "--format=%P", &merge]),
            format!("{signed} {base}")
        );
        assert_eq!(
            bare_git(&origin, &["show", "-s", "--format=%s", &merge]),
            format!("Merge main into {BRANCH}")
        );
        let file = bare_git(&origin, &["show", &format!("{head}:README.md")]);
        if case == Case::Claims {
            assert!(
                file.starts_with("ours") && file.ends_with("new last"),
                "{file}"
            );
            let kept = bare_git(&origin, &["show", &format!("{head}:evidence/claims.json")]);
            assert_eq!(kept, main_claims.trim_end());
            let moved = bare_git(
                &origin,
                &[
                    "show",
                    &format!("{head}:evidence/claims/7-signed-work.json"),
                ],
            );
            let moved: Value = serde_json::from_str(&moved).unwrap();
            assert_eq!(
                moved,
                json!({"claims": [
                    {"id": "AC-3", "claim": "the pull request's claim", "tests": []}
                ]})
            );
            for want in [
                "Resolved `evidence/claims.json` without a model",
                "moved the 1 claim this pull request added to \
                 `evidence/claims/7-signed-work.json`",
                "`AC-2` is now `AC-3`",
            ] {
                assert!(posted[0].contains(want), "missing {want:?} in {posted:?}");
            }
        } else if case == Case::Clean {
            assert!(
                file.starts_with("ours") && file.ends_with("new last"),
                "{file}"
            );
            assert!(posted[0].contains("cleanly and pushed"), "{posted:?}");
        } else if case == Case::LintsOnly {
            assert!(
                file.starts_with("both intents") && !file.contains("<<<<<<<"),
                "{file}"
            );
            for want in [
                "after resolving `README.md`",
                "Checks passed: `fmt`, `clippy`.",
                "CI verifies the merge: this round left `both-intents` to the pull request's \
                 CI, which runs the tests on the new head.",
            ] {
                assert!(posted[0].contains(want), "missing {want:?} in {posted:?}");
            }
            assert!(
                !temp.path().join("check-runs.txt").exists(),
                "the conflict round ran the suite"
            );
        } else {
            assert!(
                file.starts_with("both intents") && !file.contains("<<<<<<<"),
                "{file}"
            );
            for want in [
                "after resolving `README.md`",
                "`fake-model`",
                "Checks passed: `both-intents`",
            ] {
                assert!(posted[0].contains(want), "missing {want:?} in {posted:?}");
            }
        }
        assert!(
            posted[0].contains(&format!("signed work is the earlier commit `{signed}`")),
            "{posted:?}"
        );
        assert!(
            posted[0].contains("came after the sign-offs")
                && posted[0].contains("A person still merges"),
            "{posted:?}"
        );
        assert!(read_note(&clone, &head).await.unwrap().is_none());
    } else {
        assert_eq!(head, signed, "{case:?}");
        assert_eq!(git(&clone, &["rev-parse", BRANCH]), signed, "{case:?}");
        if should_comment {
            assert!(
                posted[0].contains("in `README.md`: they need resolving by hand"),
                "{posted:?}"
            );
        }
        let first = match case {
            Case::FixFails | Case::CheckFailure => "checks failed: both-intents",
            Case::OutsideFails => {
                "the merge resolution changed files other than the conflicts: `helper.txt`"
            }
            _ => "",
        };
        if !first.is_empty() {
            for want in [
                format!("Attempt 1: {first}"),
                "Fix attempt 1: checks failed: both-intents".to_owned(),
                "Fix attempt 2: checks failed: both-intents".to_owned(),
            ] {
                assert!(posted[0].contains(&want), "missing {want:?} in {posted:?}");
            }
        }
        // The comment's first line says why the round gave up and whether another round helps.
        match case {
            Case::OutsideGuard => {
                let first_line = posted[0].lines().next().unwrap();
                for want in [
                    "The model's resolution also changed `helper.txt`, which a conflict round \
                     may not change.",
                    "resolve it by hand",
                ] {
                    assert!(
                        first_line.contains(want),
                        "missing {want:?} in {first_line}"
                    );
                }
                assert!(!first_line.contains("Try another round"), "{first_line}");
            }
            Case::ModelFails => {
                let first_line = posted[0].lines().next().unwrap();
                for want in [
                    "The round gave up because the model didn't finish: the model crashed.",
                    "Another round can help: `proofkin pr retry 7 --profile boss`",
                    "**Try another round**",
                ] {
                    assert!(
                        first_line.contains(want),
                        "missing {want:?} in {first_line}"
                    );
                }
                assert!(
                    posted[0].contains("Attempt 2: the model didn't finish."),
                    "{posted:?}"
                );
            }
            _ => {}
        }
    }
    assert_eq!(
        read_note(&clone, &signed).await.unwrap().unwrap().trim(),
        note
    );
    assert_eq!(
        git(&clone, &["rev-parse", "HEAD"]),
        initial,
        "the shared checkout didn't move"
    );
    assert_eq!(
        resolver.calls.load(Ordering::SeqCst),
        match case {
            Case::Resolved
            | Case::Paused
            | Case::StaleBase
            | Case::StatusRefused
            | Case::Retargeted
            | Case::OutsideGuard
            | Case::LintsOnly => 1,
            Case::Markers
            | Case::CheckTimeout
            | Case::RetryOnNewBase
            | Case::RetryOnNewHead
            | Case::ModelFails
            | Case::FixCommit
            | Case::PausedRound => 2,
            Case::CheckFailure
            | Case::ManualRetry
            | Case::RetryProgress
            | Case::ResumeStopped
            | Case::FixFails
            | Case::OutsideFails => 3,
            _ => 0,
        },
        "{case:?}"
    );

    let retry_base = if case == Case::RetryOnNewBase {
        // Only origin changes. GitHub keeps reporting the same base OID and conflict.
        commit(&seed, "unrelated.txt", "new base\n", "Another base commit");
        git(&seed, &["push", "-q", "origin", "main"]);
        let newer = git(&seed, &["rev-parse", "HEAD"]);
        wait_for(case, "a comment on the newly fetched base", || {
            commented() >= 2
        })
        .await;
        assert_eq!(commented(), 2);
        let posted = comments(gh);
        assert!(
            posted[1].contains(&format!("main at `{newer}`")),
            "{posted:?}"
        );
        assert_eq!(resolver.calls.load(Ordering::SeqCst), 4);
        assert_eq!(bare_git(&origin, &["rev-parse", BRANCH]), signed);
        Some(newer)
    } else {
        None
    };

    if case == Case::ResumeStopped {
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        edit_receipt(&boss_profile, |receipt| {
            receipt["work"].as_object_mut().unwrap().remove("repo");
        });
        let text = concat!(
            "claim: checked The signed work passes its checks\n",
            "make @worker:app verify=both-intents claim=checked Signed work",
            "\n",
            "ship after make pr @worker:app comments=off reviewers=none",
        );
        let plan = Plan::parse(text).unwrap();
        let states = [
            (
                "make".to_owned(),
                StepState::Done {
                    peer: "worker".into(),
                    output: "Signed work".into(),
                    evidence: Some(record),
                    verified: true,
                    patch,
                    model: None,
                    note: None,
                    pull: None,
                    built_on: None,
                    repo: None,
                    handed_on_by: Vec::new(),
                },
            ),
            (
                "ship".to_owned(),
                StepState::Cancelled {
                    peer: Some("worker".into()),
                    by: "boss".into(),
                    why: None,
                },
            ),
        ]
        .into();
        let mut run = RunRecord::new(
            "boss",
            &boss.id().to_string(),
            text,
            &plan,
            &states,
            unix_now(),
        );
        run.id = RUN.into();
        run.peer_ids = proofkin::runs::peer_ids(&boss);
        run.save(&boss_profile.runs_dir()).unwrap();
        let mut trust = boss.trusted();
        let mut opener = trust.get(&worker.id()).unwrap().clone();
        opener.addrs = worker.addr().addrs;
        trust.allow(opener);
        trust.save(&boss_profile.trust_path()).unwrap();
        boss.shutdown().await;

        let mut cli = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"));
        tokio::process::Command::env(&mut cli, "PROOFKIN_HOME", &home);
        // The boss's key is in its secrets folder (the profile was opened outside the
        // default home); with this home as default, the CLI would use the OS credential
        // store where there is one (Windows) and get another identity.
        tokio::process::Command::env(&mut cli, "PROOFKIN_SECRET_STORE", "file");
        let child = cli
            .args([
                "pr",
                "retry",
                "7",
                "--profile",
                "boss",
                "--network",
                "local",
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        // Its output is read while it runs: if it ends before the update, the test says why
        // at once instead of waiting out the update.
        let mut answer = tokio::spawn(child.wait_with_output());
        tokio::select! {
            biased;
            () = wait_for(case, "the resumed step to update its original PR", || {
                commented() == 2
            }) => {}
            ended = &mut answer => {
                let out = ended.unwrap().unwrap();
                panic!(
                    "pr retry ended before updating the PR: {}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr),
                );
            }
        }
        let retried = bare_git(&origin, &["rev-parse", BRANCH]);
        assert_eq!(
            bare_git(&origin, &["show", "-s", "--format=%P", &retried]),
            format!("{signed} {base}")
        );
        reply(gh, "MERGED", "UNKNOWN", &base, &retried);
        let answer = timeout(wait(), answer).await.unwrap().unwrap().unwrap();
        assert!(
            answer.status.success(),
            "{}",
            String::from_utf8_lossy(&answer.stderr)
        );
        assert!(
            String::from_utf8_lossy(&answer.stdout)
                .contains("resuming run retry-test: reusing make; running ship")
        );
        let runs = RunRecord::list(&boss_profile.runs_dir()).unwrap();
        assert_eq!(runs.len(), 2);
        let resumed = runs.iter().find(|run| run.id != RUN).unwrap();
        assert_eq!(resumed.resumes.as_deref(), Some(RUN));
        assert!(resumed.passed, "{resumed:?}");
        assert_eq!(resumed.steps_done, 2);
        assert_eq!(resumed.step_outcomes["ship"], "pull request #7 merged");
        assert_eq!(resolver.calls.load(Ordering::SeqCst), 4);
        worker.shutdown().await;
        return;
    }

    let head = if matches!(case, Case::ManualRetry | Case::RetryProgress) {
        let body = &posted[0];
        assert!(
            body.contains("Attempt 1: checks failed: `both-intents` (`lib::merge::keeps_ours`)"),
            "{body}"
        );
        assert!(
            body.contains(
                "Fix attempt 1: checks failed: `both-intents` (`lib::merge::keeps_theirs`)"
            ),
            "{body}"
        );
        assert!(
            body.ends_with("`proofkin pr retry 7 --profile boss`"),
            "{body}"
        );
        if case == Case::RetryProgress {
            use proofkin::pulls::retry::{Requested, request};
            let Requested::Live(pull) = request(&boss_profile, "7").unwrap() else {
                panic!("the new round must be requested on the live step");
            };
            assert_eq!(pull.number, 7);
        } else {
            let mut cli = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"));
            tokio::process::Command::env(&mut cli, "PROOFKIN_HOME", &home);
            tokio::process::Command::env(&mut cli, "PROOFKIN_SECRET_STORE", "file");
            let answer = cli
                .args(["pr", "retry", "7", "--profile", "boss"])
                .output()
                .await
                .unwrap();
            assert!(
                answer.status.success(),
                "{}",
                String::from_utf8_lossy(&answer.stderr)
            );
            assert!(
                String::from_utf8_lossy(&answer.stdout).contains("Asked the pull request step")
            );
        }
        wait_for(case, "the manually requested update", || commented() == 2).await;
        assert_eq!(resolver.calls.load(Ordering::SeqCst), 4);
        let retried = bare_git(&origin, &["rev-parse", BRANCH]);
        assert_eq!(
            bare_git(&origin, &["show", "-s", "--format=%P", &retried]),
            format!("{signed} {base}")
        );
        retried
    } else if case == Case::RetryOnNewHead {
        git(&seed, &["fetch", "-q", "origin", BRANCH]);
        git(&seed, &["switch", "-q", "--detach", &signed]);
        commit(
            &seed,
            "contributor.txt",
            "Other work",
            "A contributor's change",
        );
        git(
            &seed,
            &["push", "-q", "origin", &format!("HEAD:refs/heads/{BRANCH}")],
        );
        let adopted = git(&seed, &["rev-parse", "HEAD"]);
        reply(gh, "OPEN", "CONFLICTING", &base, &adopted);
        wait_for(case, "a conflict update on the adopted head", || {
            commented() == 2
        })
        .await;
        let pushed = bare_git(&origin, &["rev-parse", BRANCH]);
        assert_eq!(
            bare_git(&origin, &["show", "-s", "--format=%P", &pushed]),
            format!("{adopted} {base}")
        );
        assert_eq!(git(&clone, &["rev-parse", BRANCH]), pushed);
        assert_eq!(resolver.calls.load(Ordering::SeqCst), 3);
        let posted = comments(gh);
        assert!(
            posted[1].contains(&format!("Based on commit `{adopted}`")),
            "{posted:?}"
        );
        assert!(posted[1].contains("came after the sign-offs"), "{posted:?}");
        pushed
    } else {
        head
    };

    reply(gh, "MERGED", "UNKNOWN", &base, &head);
    let (done, progress) = timeout(wait(), task).await.unwrap().unwrap();
    assert!(done.ok, "{case:?}: {}", done.output);
    if case == Case::RetryProgress {
        let stalled = progress
            .iter()
            .position(|p| p.retry)
            .expect("a failed round needs a person");
        assert_eq!(progress[stalled].phase, Phase::PullRequest);
        assert!(progress[stalled].pull.is_some());
        assert_eq!(
            progress[..stalled]
                .iter()
                .filter(|p| p.phase == Phase::Running)
                .map(|p| p.attempt)
                .collect::<Vec<_>>(),
            [Some(1), Some(1), Some(2)],
            "the step waits only after the resolution and both fix attempts fail",
        );
        let next = progress
            .iter()
            .enumerate()
            .skip(stalled + 1)
            .find(|(_, p)| p.text.contains("merging main"))
            .map(|(i, _)| i)
            .expect("a fresh round was requested");
        assert!(progress[stalled..next].iter().all(|p| p.retry));
        assert!(progress[next..].iter().all(|p| !p.retry));
    }
    let updates: Vec<_> = progress
        .iter()
        .filter(|p| p.phase == Phase::PullRequest)
        .map(|p| p.text.as_str())
        .collect();
    if case == Case::CheckTimeout {
        let waiting = updates.iter().position(|text| {
            text.contains("trying again at ")
                && text.contains("UTC: the last try stopped for the machine: check both-intents timed out after 3s")
        }).expect("the progress didn't show the check's timeout and retry time");
        assert!(
            updates[waiting + 1..]
                .iter()
                .any(|text| text.contains("merging main"))
        );
        assert_eq!(
            progress
                .iter()
                .filter(|p| p.phase == Phase::Running)
                .map(|p| p.attempt)
                .collect::<Vec<_>>(),
            [Some(1), Some(1)],
            "a machine stop must not spend an attempt",
        );
        assert!(
            status_calls(gh)
                .iter()
                .all(|(_, status)| status["state"] != "failure")
        );
    }
    for base in std::iter::once(&base).chain(retry_base.iter()) {
        let start = format!("merging main at `{base}` into {BRANCH}");
        assert_eq!(
            updates.iter().filter(|text| text.contains(&start)).count(),
            match case {
                Case::CheckTimeout
                | Case::ManualRetry
                | Case::RetryProgress
                | Case::RetryOnNewHead
                | Case::PausedRound => 2,
                Case::Off => 0,
                _ => 1,
            },
            "{updates:?}"
        );
    }
    if case == Case::Off {
        assert!(posted.is_empty());
        assert!(!updates.iter().any(|text| text.contains("merging main")));
    } else if case == Case::Retargeted {
        assert!(posted.is_empty());
        assert!(
            updates
                .iter()
                .any(|text| text.contains("the reported conflict is out of date")),
            "{updates:?}"
        );
    } else if should_push {
        // After its push the step waits for the merge's checks; the round's report goes with it.
        assert!(
            progress.iter().any(|p| p.waiting == Some(Waiting::Github)
                && p.text.contains("waiting for GitHub checks on `")
                && p.text.contains(&format!("(Merge main into {BRANCH})"))
                && p.last_round
                    .as_deref()
                    .is_some_and(|round| round.contains("and pushed"))),
            "{updates:?}"
        );
    } else {
        assert!(
            progress.iter().any(|p| p.waiting == Some(Waiting::Person)
                && p.text.contains("they need resolving by hand")),
            "{updates:?}"
        );
        // The wait names where the person starts: the files and the failing check.
        if matches!(case, Case::FixFails | Case::OutsideFails) {
            assert!(
                progress.iter().any(|p| p.waiting == Some(Waiting::Person)
                    && p.text.contains(
                        "the fix after the merge changed `helper.txt` outside the conflicts, \
                         and checks failed: both-intents"
                    )),
                "{updates:?}"
            );
        }
        // The card says the same reason as the comment.
        let why = match case {
            Case::OutsideGuard => Some("The model's resolution also changed `helper.txt`"),
            Case::ModelFails => Some("the model didn't finish: the model crashed"),
            _ => None,
        };
        if let Some(why) = why {
            assert!(
                progress
                    .iter()
                    .any(|p| p.waiting == Some(Waiting::Person) && p.text.contains(why)),
                "{updates:?}"
            );
        }
    }
    let warnings: Vec<_> = updates
        .iter()
        .filter(|text| text.contains("couldn't set the proofkin commit status"))
        .collect();
    assert_eq!(
        warnings.len(),
        usize::from(case == Case::StatusRefused),
        "{updates:?}"
    );
    if let Some(warning) = warnings.first() {
        assert!(warning.contains("HTTP 403"), "{warning}");
    }
    // A wait for one of the machine's check slots, which other tests can hold, isn't a run.
    let checks = progress
        .iter()
        .filter(|p| p.phase == Phase::Checking && !p.text.starts_with("waiting for a check slot"))
        .count();
    assert_eq!(
        checks,
        match case {
            Case::Resolved
            | Case::Paused
            | Case::PausedRound
            | Case::StaleBase
            | Case::StatusRefused
            | Case::Retargeted
            | Case::RetryOnNewHead => 1,
            Case::CheckTimeout | Case::FixCommit | Case::OutsideFails | Case::LintsOnly => 2,
            Case::CheckFailure | Case::FixFails => 3,
            Case::ManualRetry | Case::RetryProgress => 4,
            _ => 0,
        },
        "{case:?}"
    );
    if case == Case::Clean {
        let again = boss
            .delegate_verified(worker.id(), original_ask)
            .await
            .unwrap();
        assert!(
            again.ok && again.output.contains("Pull request #7 was merged"),
            "{}",
            again.output
        );
        assert_eq!(bare_git(&origin, &["rev-parse", BRANCH]), head);
    }
    boss.shutdown().await;
    worker.shutdown().await;
}

#[test]
fn a_requested_update_runs_only_the_steps_own_checks_and_leaves_the_suite_to_ci() {
    with_fake_gh_run(
        "a_requested_update_runs_only_the_steps_own_checks_and_leaves_the_suite_to_ci",
        async |gh| run_update(gh, Case::UpdateOwnChecks).await,
    );
}

#[test]
fn a_requested_update_runs_the_steps_own_suite_when_ci_runs_no_tests() {
    with_fake_gh_run(
        "a_requested_update_runs_the_steps_own_suite_when_ci_runs_no_tests",
        async |gh| run_update(gh, Case::UpdateSuiteWithoutCi).await,
    );
}

#[test]
fn a_requested_update_reports_a_check_that_fails_at_the_base_too_as_the_workers() {
    with_fake_gh_run(
        "a_requested_update_reports_a_check_that_fails_at_the_base_too_as_the_workers",
        async |gh| run_update(gh, Case::UpdateWorkerFailure).await,
    );
}

#[test]
fn a_requested_update_whose_merge_breaks_its_own_check_pushes_a_fix_commit_checked_alike() {
    with_fake_gh_run(
        "a_requested_update_whose_merge_breaks_its_own_check_pushes_a_fix_commit_checked_alike",
        async |gh| run_update(gh, Case::UpdateMergeBreaks).await,
    );
}

#[test]
fn a_pull_request_merged_during_an_update_round_ends_its_step_at_once() {
    with_fake_gh_run(
        "a_pull_request_merged_during_an_update_round_ends_its_step_at_once",
        async |gh| run_update(gh, Case::UpdateMergedMeanwhile).await,
    );
}

#[test]
fn a_step_opens_its_pull_request_with_the_latest_base_merged_and_checked() {
    with_fake_gh_run(
        "a_step_opens_its_pull_request_with_the_latest_base_merged_and_checked",
        async |gh| run_update(gh, Case::OpenMerged).await,
    );
}

#[test]
fn a_first_push_whose_changed_build_times_out_opens_with_a_warning_and_ci_decides() {
    with_fake_gh_run(
        "a_first_push_whose_changed_build_times_out_opens_with_a_warning_and_ci_decides",
        async |gh| run_update(gh, Case::OpenChangedTimeout).await,
    );
}

#[test]
fn a_first_push_waits_for_a_loaded_worker_and_rechecks_without_spending_a_try() {
    with_fake_gh_run(
        "a_first_push_waits_for_a_loaded_worker_and_rechecks_without_spending_a_try",
        async |gh| run_update(gh, Case::OpenLoaded).await,
    );
}

#[test]
fn a_first_push_whose_changed_test_fails_does_not_open_the_pull_request() {
    with_fake_gh_run(
        "a_first_push_whose_changed_test_fails_does_not_open_the_pull_request",
        async |gh| run_update(gh, Case::OpenChangedFails).await,
    );
}

#[test]
fn a_first_push_whose_changed_tests_do_not_build_does_not_open_the_pull_request() {
    with_fake_gh_run(
        "a_first_push_whose_changed_tests_do_not_build_does_not_open_the_pull_request",
        async |gh| run_update(gh, Case::OpenBuildFails).await,
    );
}

#[test]
fn a_base_commit_whose_ci_failed_is_not_merged_in_before_the_push() {
    with_fake_gh_run(
        "a_base_commit_whose_ci_failed_is_not_merged_in_before_the_push",
        async |gh| run_update(gh, Case::OpenBaseFailed).await,
    );
}

#[test]
fn an_update_round_merges_the_base_again_when_it_moved_on_during_the_round() {
    with_fake_gh_run(
        "an_update_round_merges_the_base_again_when_it_moved_on_during_the_round",
        async |gh| run_update(gh, Case::UpdateMainMovesAgain).await,
    );
}

/// A check that runs `script` with node, in a file of its own in `dir`.
fn script_check(dir: &Path, script: &str) -> String {
    let path = dir.join("check.cjs");
    fs::write(&path, script).unwrap();
    format!(r#"node "{}""#, path.display())
}

/// The lines of the log a [`logged_check`] in `dir` wrote: one for each time it ran.
fn check_runs(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("check-runs.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The boss's merge queue asks the worker to merge main into the step's pull request, which
/// doesn't conflict with it (#2849, #2805).
async fn run_update(gh: &Path, case: Case) {
    let temp = tempfile::tempdir().unwrap();
    let (origin, seed, clone) = local_clones(temp.path());
    let changed = matches!(
        case,
        Case::OpenChangedTimeout | Case::OpenChangedFails | Case::OpenBuildFails
    );
    if changed {
        // One added test out of four: small enough for changed to run on the worker.
        fs::create_dir(seed.join("tests")).unwrap();
        commit(
            &seed,
            "Cargo.toml",
            "[package]\nname = \"first_push\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
            "Package",
        );
        commit(
            &seed,
            "tests/base.rs",
            "#[test]\nfn a() {}\n#[test]\nfn b() {}\n#[test]\nfn c() {}\n",
            "Base tests",
        );
        git(&seed, &["push", "-q", "origin", "main"]);
        git(&clone, &["pull", "-q", "--ff-only", "origin", "main"]);
    }
    let initial = git(&clone, &["rev-parse", "HEAD"]);
    let dir = |name: &str| {
        let dir = temp.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    };
    let (own_dir, suite_dir, lint_dir) = (dir("own"), dir("suite"), dir("lint"));
    let own = match case {
        Case::OpenChangedTimeout | Case::OpenChangedFails | Case::OpenBuildFails => {
            "built-in changed".to_owned()
        }
        Case::OpenLoaded => script_check(
            &own_dir,
            "const fs = require('node:fs');
const log = require('node:path').join(__dirname, 'check-runs.txt');
if (fs.readFileSync('README.md', 'utf8').startsWith('ours')) {
    fs.appendFileSync(log, 'merge\\n');
    if (fs.readFileSync(log, 'utf8').match(/merge/g).length <= 3) setTimeout(() => {}, 60000);
}",
        ),
        Case::UpdateOwnChecks
        | Case::UpdateSuiteWithoutCi
        | Case::OpenMerged
        | Case::OpenBaseFailed => logged_check(&own_dir, "false", false),
        Case::UpdateWorkerFailure => logged_check(&own_dir, "false", true),
        // Main moves on again the first time it runs: while the round checks its merge.
        Case::UpdateMainMovesAgain => script_check(
            &own_dir,
            &format!(
                "const fs = require('node:fs');
const marker = {marker};
if (!fs.existsSync(marker)) {{
    fs.writeFileSync(marker, '');
    const seed = {seed};
    const git = (...args) => require('node:child_process').execFileSync('git', ['-C', seed, ...args]);
    fs.writeFileSync(require('node:path').join(seed, 'again.txt'), 'main' + String.fromCharCode(10));
    git('add', '--', 'again.txt');
    git('-c', 'user.name=test', '-c', 'user.email=test@test', 'commit', '-qm', 'Main moves again');
    git('push', '-q', 'origin', 'main');
}}",
                marker = serde_json::to_string(&own_dir.join("moved")).unwrap(),
                seed = serde_json::to_string(&seed).unwrap(),
            ),
        ),
        // The pull request merges while the round checks the merge.
        Case::UpdateMergedMeanwhile => script_check(
            &own_dir,
            &format!(
                "require('node:fs').copyFileSync({}, {});",
                serde_json::to_string(&gh.join("merged.json")).unwrap(),
                serde_json::to_string(&gh.join("answer.json")).unwrap(),
            ),
        ),
        // It fails only with both the change and main's file, until a fix adds `fixed.txt`.
        Case::UpdateMergeBreaks => script_check(
            &own_dir,
            "const fs = require('node:fs');
if (fs.readFileSync('README.md', 'utf8').startsWith('ours')
    && fs.existsSync('from-main.txt') && !fs.existsSync('fixed.txt')) {
    console.error('error: the merge breaks the change');
    process.exitCode = 1;
}",
        ),
        case => panic!("{case:?} isn't an update"),
    };
    // The suite and the folder's pull request check fail, and log that they ran, if they run.
    // Without a CI that runs the tests, the round runs the suite, which passes.
    let no_ci = case == Case::UpdateSuiteWithoutCi;
    let suite = if no_ci {
        logged_check(&suite_dir, "false", false)
    } else {
        logged_check(&suite_dir, "true", true)
    };
    let lint = logged_check(&lint_dir, "true", true);
    let wt = Worktree::create(&clone, &temp.path().join("worktrees"), BRANCH)
        .await
        .unwrap();
    fs::write(wt.path.join("README.md"), readme_with("ours", "last")).unwrap();
    if changed {
        if case == Case::OpenChangedTimeout {
            fs::write(
                wt.path.join("build.rs"),
                "fn main() { std::thread::sleep(std::time::Duration::from_secs(60)); }\n",
            )
            .unwrap();
        }
        let test = match case {
            Case::OpenChangedFails => "#[test]\nfn added() { panic!(\"failed test\"); }\n",
            Case::OpenBuildFails => "#[test]\nfn added() { compile_error!(\"build failed\"); }\n",
            _ => "#[test]\nfn added() {}\n",
        };
        fs::write(wt.path.join("tests/added.rs"), test).unwrap();
    }
    let (worked, _) = wt.commit("Signed work").await.unwrap();
    git(&clone, &["push", "-q", "origin", BRANCH]);
    let signed = worked.commit.as_ref().unwrap().clone();
    let home = temp.path().join("home");
    let boss_profile = Profile::open_in(&home.join("profiles"), "boss").unwrap();
    let boss_key = boss_profile.identity().unwrap();
    let worker_key = SecretKey::generate();
    let mut record = Evidence::new(
        EvidenceKind::Task,
        "worker",
        worker_key.public(),
        boss_key.public(),
        1,
    );
    record.git = Some(worked);
    record.provider = Some(Provider::Copilot);
    let own_name = if changed { "changed" } else { CHECK };
    for (name, command) in [(own_name, &own), ("test", &suite)] {
        record.checks.push(CheckResult {
            name: name.into(),
            command: command.clone(),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1,
            output: String::new(),
            cost: None,
        });
    }
    let record = record.sign("Signed work", &worker_key);
    wt.note(&signed, &serde_json::to_string(&record).unwrap())
        .await
        .unwrap();
    drop(wt);

    let resolver = Arc::new(Resolver {
        case,
        gh: gh.to_owned(),
        calls: AtomicUsize::new(0),
        finish_ci: Notify::new(),
        main: None,
    });
    let mut worker = AgentConfig::new("worker", worker_key);
    worker.network = Network::Local;
    worker.worktrees_dir = temp.path().join("maintenance");
    if matches!(case, Case::UpdateMergeBreaks | Case::OpenLoaded) {
        worker.executor = Some(resolver.clone());
    }
    let checks: std::collections::BTreeMap<String, String> = [
        (CHECK.to_owned(), own.clone()),
        ("test".to_owned(), suite),
        ("lint".to_owned(), lint),
    ]
    .into();
    let share = worker
        .shares
        .add_with("app", &clone, Access::Full, checks, true)
        .unwrap();
    let (pulls, _) = test_pulls(&home, share, case);
    worker.pulls = Some(pulls.clone());
    worker.shares.set_pull_requests("app", true, false).unwrap();
    worker
        .shares
        .set_pull_request_checks("app", &["lint".into()])
        .unwrap();
    if !no_ci {
        // The pull request's CI runs the suite.
        worker
            .shares
            .set_ci_checks("app", &["test".into()])
            .unwrap();
    }
    worker.trust.allow(TrustedPeer {
        name: "requester-alias".into(),
        id: boss_key.public(),
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::Full,
        shares: vec!["app".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    });
    let mut boss = AgentConfig::new("boss", boss_key);
    boss.network = Network::Local;
    boss.pull_retries = Some(boss_profile.clone());
    boss.task_ids = Some(boss_profile.task_ids_path());
    boss.trust.allow(TrustedPeer {
        name: "worker".into(),
        id: worker.secret_key.public(),
        addrs: Default::default(),
        can_delegate: false,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 0,
        access: Access::ReadOnly,
        shares: Vec::new(),
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    });
    fs::write(gh.join("calls.jsonl"), "").unwrap();
    fs::write(gh.join("statuses.jsonl"), "").unwrap();
    if case.opens_on_merge() {
        // Main moved on after the step's work was committed.
        move_main(&seed, "from-main.txt");
        if case == Case::OpenBaseFailed {
            let failed = json!({"data": {"repository": {"object": {"statusCheckRollup": {
                "state": "FAILURE",
                "contexts": {"nodes": [{"name": "ci", "conclusion": "FAILURE"}]}
            }}}}});
            fs::write(gh.join("base-checks.json"), failed.to_string()).unwrap();
        }
        // No pull request yet: the step opens it.
        let mut unopened = pull_reply("OPEN", "UNKNOWN", &initial, &signed);
        let url = unopened["data"]["repository"]["pullRequests"]["nodes"][0]["url"].clone();
        fs::write(gh.join("create-url.txt"), url.as_str().unwrap()).unwrap();
        unopened["data"]["repository"]["pullRequests"]["nodes"] = json!([]);
        fs::write(gh.join("answer.json"), unopened.to_string()).unwrap();
    } else {
        reply(gh, "OPEN", "MERGEABLE", &initial, &signed);
    }
    let (worker, _worker_events) = Box::pin(Agent::bind(worker)).await.unwrap();
    let (boss, _boss_events) = Box::pin(Agent::bind(boss)).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    wait_for(case, "the peer handshake", || {
        !boss.peers().is_empty() && !worker.peers().is_empty()
    })
    .await;
    let held = if case == Case::OpenLoaded {
        let hold = LlmTask::new(Provider::Copilot, HOLD_SLOT).in_share("app");
        let pending = boss.send_task(worker.id(), hold, None).unwrap();
        wait_for(case, "one occupied slot", || {
            boss.peers()
                .iter()
                .any(|p| p.load.as_ref().is_some_and(|l| l.running == 1))
        })
        .await;
        Some(pending)
    } else {
        None
    };
    let mut task = LlmTask::new(Provider::Copilot, "Open the pull request").in_share("app");
    task.pull_request = Some(Box::new(PullRequestAsk {
        branch: BRANCH.into(),
        commit: signed.clone(),
        title: "Signed work".into(),
        signoffs: Vec::new(),
        reviewers: Vec::new(),
        update_off: false,
        comments_off: true,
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
    }));
    let again = task.clone();
    let pending = boss
        .send_task(
            worker.id(),
            task,
            Some(Origin {
                run: None,
                plan: None,
                step: Some("ship".into()),
                task: None,
                repair: None,
            }),
        )
        .unwrap();
    let task_id = pending.task_id();
    // Each progress's text and opening warning, and the report of each round that ended.
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let rounds = Arc::new(Mutex::new(Vec::<String>::new()));
    let task = tokio::spawn({
        let (seen, rounds) = (seen.clone(), rounds.clone());
        async move {
            pending
                .finish(|p| {
                    let mut seen = seen.lock().unwrap();
                    seen.push(p.text.clone());
                    if let Some(warning) = &p.opening_warning {
                        seen.push(warning.to_string());
                    }
                    rounds.lock().unwrap().extend(p.last_round.clone());
                })
                .await
                .unwrap()
        }
    });
    let polled = || pulls.polled.load(Ordering::SeqCst);
    let commented = || pulls.commented.load(Ordering::SeqCst);
    if matches!(case, Case::OpenChangedFails | Case::OpenBuildFails) {
        wait_for(case, "the failed opening check", || {
            task.is_finished() || gh.join("created-branches.txt").exists()
        })
        .await;
        assert!(!gh.join("created-branches.txt").exists());
        let done = task.await.unwrap();
        assert!(
            !done.ok && done.output.contains("checks failed:") && done.output.contains("changed"),
            "{}",
            done.output
        );
        assert!(!done.output.contains("CI decides"), "{}", done.output);
        assert_eq!(bare_git(&origin, &["rev-parse", BRANCH]), signed);
        boss.shutdown().await;
        worker.shutdown().await;
        return;
    }
    if case.opens_on_merge() {
        timeout(wait(), async {
            while commented() == 0 && !task.is_finished() {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            let seen = seen.lock().unwrap();
            panic!("no comment on the opened pull request; progress: {seen:?}")
        });
        let head = bare_git(&origin, &["rev-parse", BRANCH]);
        let base = git(&seed, &["rev-parse", "HEAD"]);
        let short: String = base.chars().take(7).collect();
        let posted = comments(gh).join("\n");
        if case == Case::OpenBaseFailed {
            // It opened at the signed work, without main's commit whose CI failed, unchecked.
            assert_eq!(head, signed, "{posted}");
            assert!(
                posted.contains(&format!(
                    "main moved on to `{short}`, but CI's `ci` failed there, so the push leaves \
                     it out and keeps the base it has."
                )),
                "{posted}"
            );
            let calls = fs::read_to_string(gh.join("calls.jsonl")).unwrap();
            assert!(
                calls
                    .lines()
                    .any(|call| call.contains("BatchChecks") && call.contains(&base)),
                "{calls}"
            );
            assert!(check_runs(&own_dir).is_empty());
        } else {
            // It opened at main merged into the signed work, checked with the step's own check.
            assert_eq!(
                bare_git(&origin, &["show", "-s", "--format=%P", &head]),
                format!("{signed} {base}"),
                "{posted}"
            );
            assert!(
                posted.contains(&format!("Merged main at `{short}` right before the push.")),
                "{posted}"
            );
            assert!(
                posted.contains(&format!(
                    "Checked the merge on this worker with `{own_name}`."
                )),
                "{posted}"
            );
            if case == Case::OpenLoaded {
                let seen = seen.lock().unwrap();
                assert_eq!(
                    seen.iter()
                        .filter(|s| s.contains("waiting for the machine:")
                            && s.contains("without using a try")
                            && s.contains("check both-intents timed out"))
                        .count(),
                    3,
                    "{seen:?}"
                );
                // A fourth run wouldn't be possible if the first three had spent tries.
                assert_eq!(check_runs(&own_dir), ["merge"; 4]);
                drop(held);
            } else if !changed {
                assert_eq!(check_runs(&own_dir), ["baseline"]);
            }
        }
        assert!(check_runs(&suite_dir).is_empty());
        assert!(check_runs(&lint_dir).is_empty());
        let mut merged = pull_reply("MERGED", "UNKNOWN", &base, &head);
        if changed {
            merged["data"]["repository"]["pullRequest"]["commits"] = json!({"nodes": [{"commit": {
                "oid": head, "statusCheckRollup": {"state": "SUCCESS", "contexts": {
                    "pageInfo": {"hasNextPage": false},
                    "nodes": [{"name": "test", "status": "COMPLETED",
                               "conclusion": "SUCCESS", "isRequired": true}]
                }}
            }}]});
        }
        fs::write(gh.join("answer.json"), merged.to_string()).unwrap();
        let done = timeout(wait(), task).await.unwrap().unwrap();
        assert!(done.ok, "{}", done.output);
        if changed {
            let warning = "`changed` timed out on this worker; CI decides.";
            let body = fs::read_to_string(gh.join("pr-bodies.txt")).unwrap();
            assert!(body.contains(warning), "{body}");
            assert!(seen.lock().unwrap().iter().any(|s| s == warning));
            assert!(
                done.verified && done.output.contains(warning),
                "{}",
                done.output
            );
            let opening = done.evidence.unwrap();
            assert!(
                matches!(opening.checks.as_slice(), [c] if c.name == "changed"
                && c.timed_out_for_ci() && c.output.contains("building the tests"))
            );
            assert_eq!(opening.pull_request.as_ref().unwrap().head, head);
            let text = "claim: C-1 it works\n\
                        work @worker:app verify=changed claims=C-1 Do it\n\
                        ship after work pr @worker:app";
            let plan = Plan::parse(text).unwrap();
            let state = |e| StepState::Done {
                peer: "worker".into(),
                output: String::new(),
                evidence: Some(e),
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            };
            let verdict = |opening| {
                let states = std::collections::BTreeMap::from([
                    ("work".into(), state(record.clone())),
                    ("ship".into(), state(opening)),
                ]);
                RunRecord::new("boss", "x", text, &plan, &states, 0).claim_results()[0].verdict
            };
            assert_eq!(verdict(opening.clone()), proofkin::runs::Verdict::Proven);
            let mut failed = opening.clone();
            failed.pull_request.as_mut().unwrap().checks[0].result = "FAILURE".into();
            assert_eq!(verdict(failed), proofkin::runs::Verdict::Unverified);
            let mut missing = opening;
            missing.pull_request = None;
            assert_eq!(verdict(missing), proofkin::runs::Verdict::Unverified);
            // A step sent again after its worker restarted goes on from the recorded head, and
            // its result still has what timed out as the first one opened it.
            let resumed = boss
                .send_task(
                    worker.id(),
                    again,
                    Some(Origin {
                        run: None,
                        plan: None,
                        step: Some("ship".into()),
                        task: None,
                        repair: None,
                    }),
                )
                .unwrap();
            let resumed = timeout(wait(), resumed.finish(|_| {}))
                .await
                .unwrap()
                .unwrap();
            assert!(resumed.output.contains(warning), "{}", resumed.output);
            assert!(matches!(
                resumed.evidence.unwrap().checks.as_slice(),
                [c] if c.name == "changed" && c.timed_out_for_ci()
            ));
        }
        boss.shutdown().await;
        worker.shutdown().await;
        return;
    }
    if case == Case::UpdateMergedMeanwhile {
        // Its looks are an hour apart: the step registered its asks once it says it's open,
        // and only the ask below wakes it.
        let open = || {
            seen.lock()
                .unwrap()
                .iter()
                .any(|text| text.contains("is open: waiting for it to be merged"))
        };
        wait_for(case, "the open PR's step to wait", open).await;
    } else {
        wait_for(case, "the open PR to be polled", || polled() >= 1).await;
    }
    assert!(!task.is_finished());

    // Main moves on, without touching the pull request's files.
    commit(&seed, "from-main.txt", "main\n", "Main moves");
    git(&seed, &["push", "-q", "origin", "main"]);
    let base = git(&seed, &["rev-parse", "HEAD"]);
    let merged = pull_reply("MERGED", "UNKNOWN", &initial, &signed);
    fs::write(gh.join("merged.json"), merged.to_string()).unwrap();
    // As the boss's merge queue does, once: another ask, or one taken during a look, would
    // wake it again after the round.
    assert!(boss.ask_pull_update(&worker.id().to_string(), task_id));
    let started = || {
        seen.lock()
            .unwrap()
            .iter()
            .any(|text| text.contains("update: merging"))
    };
    wait_for(case, "the update round to start", started).await;

    // What the step said, for a failure's message.
    let said = || {
        let seen = seen.lock().unwrap();
        let rounds = rounds.lock().unwrap();
        let last: Vec<&String> = seen.iter().rev().take(6).collect();
        format!("progress (last first): {last:?}; rounds: {rounds:?}")
    };
    if case == Case::UpdateMergedMeanwhile {
        // The round pushes nothing, and the step looks again at once: not an hour later.
        let done = timeout(Duration::from_secs(60), task)
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "the step waited for its next look; head {}, {} comments; {}",
                    bare_git(&origin, &["rev-parse", BRANCH]),
                    commented(),
                    said()
                )
            })
            .unwrap();
        assert!(done.ok, "{}", done.output);
        assert_eq!(bare_git(&origin, &["rev-parse", BRANCH]), signed);
        assert_eq!(commented(), 0);
        boss.shutdown().await;
        worker.shutdown().await;
        return;
    }
    timeout(wait(), async {
        while commented() == 0 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{case:?}: no comment from the update round; {}", said()));
    let head = bare_git(&origin, &["rev-parse", BRANCH]);
    let posted = comments(gh).join("\n");
    let merge = if case == Case::UpdateMergeBreaks {
        assert_eq!(resolver.calls.load(Ordering::SeqCst), 1);
        assert!(
            bare_git(&origin, &["show", &format!("{head}:fixed.txt")]).starts_with("fixed"),
            "{posted}"
        );
        assert!(posted.contains("The merge alone didn't pass"), "{posted}");
        bare_git(&origin, &["show", "-s", "--format=%P", &head])
    } else if case == Case::UpdateMainMovesAgain {
        // Main as it was once the round's checks were done, merged right before the push.
        let again = git(&seed, &["rev-parse", "HEAD"]);
        assert_ne!(again, base);
        let parents = bare_git(&origin, &["show", "-s", "--format=%P", &head]);
        let merge = parents.split(' ').next().unwrap().to_owned();
        assert_eq!(parents, format!("{merge} {again}"), "{posted}");
        let short: String = again.chars().take(7).collect();
        assert!(
            posted.contains(&format!("Merged main at `{short}` right before the push.")),
            "{posted}"
        );
        merge
    } else {
        head.clone()
    };
    assert_eq!(
        bare_git(&origin, &["show", "-s", "--format=%P", &merge]),
        format!("{signed} {base}"),
        "{posted}"
    );
    // The folder's pull request check didn't run, nor the suite where CI runs it: CI runs
    // them on the merge.
    assert_eq!(
        check_runs(&suite_dir),
        if no_ci { vec!["baseline"] } else { vec![] }
    );
    assert!(check_runs(&lint_dir).is_empty());
    let checked = if no_ci {
        format!("Checked the merge on this worker with `{CHECK}`, `test`.")
    } else {
        format!("Checked the merge on this worker with `{CHECK}`.")
    };
    assert!(posted.contains(&checked), "{posted}");
    let short: String = base.chars().take(7).collect();
    let workers = format!(
        "`{CHECK}` fails on this worker at `{short}` too, without the pull request's change, \
         so its failure is this worker's, not the merge's"
    );
    match case {
        Case::UpdateOwnChecks => {
            assert_eq!(check_runs(&own_dir), ["baseline"]);
            assert!(
                posted.contains("this round left `test`, `lint` to the pull request's CI"),
                "{posted}"
            );
        }
        Case::UpdateSuiteWithoutCi => {
            assert_eq!(check_runs(&own_dir), ["baseline"]);
            assert!(
                posted.contains("this round left `lint` to the pull request's CI"),
                "{posted}"
            );
        }
        Case::UpdateWorkerFailure => {
            // Once on the merge, and once at main, without the change.
            assert_eq!(check_runs(&own_dir), ["baseline", "baseline"]);
            assert!(posted.contains(&workers), "{posted}");
            assert!(
                posted.contains(&format!(
                    "this round left `test`, `lint`, `{CHECK}` to the pull request's CI"
                )),
                "{posted}"
            );
            // The round's report goes to the boss after its comment.
            wait_for(case, "the round's report", || {
                !rounds.lock().unwrap().is_empty()
            })
            .await;
            let reported = rounds.lock().unwrap().join("\n");
            assert!(reported.contains(&workers), "{reported}");
        }
        _ => assert!(!posted.contains(&workers), "{posted}"),
    }

    reply(gh, "MERGED", "UNKNOWN", &base, &head);
    let done = timeout(wait(), task).await.unwrap().unwrap();
    assert!(done.ok, "{}", done.output);
    boss.shutdown().await;
    worker.shutdown().await;
}
