//! Pull request maintenance against fake `gh` and a real local git remote.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use common::wait;
use proofkin::evidence::{CheckResult, Evidence, EvidenceKind};
use proofkin::github::{CloneUpdate, GithubCredentials, Repo, RepoStore, TaskBase};
use proofkin::plan::{Plan, SquadStore, StepState, run_plan};
use proofkin::profile::GithubAuth;
use proofkin::protocol::{Origin, Phase, WaitCounts};
use proofkin::pulls::{
    Asked, CommitStatus, FailedCheck, Opened, ProfilePulls, PullRequestAsk, PullRequests, Review,
    ReviewThreads, Status,
};
use proofkin::runs::{RunRecord, unix_now};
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
const RUN: &str = "retry-test";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Clean,
    Resolved,
    StaleBase,
    StatusRefused,
    Markers,
    CheckFailure,
    CheckTimeout,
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
}

struct Resolver {
    case: Case,
    gh: PathBuf,
    calls: AtomicUsize,
    finish_ci: Notify,
}

#[async_trait]
impl Executor for Resolver {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(task.attempts, Some(2));
        assert_eq!(task.checks, [CHECK]);
        if self.case == Case::WaitLoad {
            assert_eq!(n, 0, "only one CI fix should run");
            assert!(task.prompt.contains("Fix a failing pull request check"));
            assert!(task.prompt.contains("fake CI failure"));
            self.finish_ci.notified().await;
            fs::write(
                ctx.workspace.join("README.md"),
                readme_with("both intents", "last"),
            )?;
            return Ok(Ran::new("Reason: fixed the failed check", None));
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
            Case::Resolved | Case::StaleBase | Case::StatusRefused | Case::Retargeted => {
                fs::write(readme, readme_with("both intents", "last"))?;
                if self.case == Case::Retargeted {
                    let path = self.gh.join("answer.json");
                    let mut reply: Value = serde_json::from_slice(&fs::read(&path)?)?;
                    reply["data"]["repository"]["pullRequest"]["baseRefName"] = json!("release");
                    fs::write(path, reply.to_string())?;
                }
            }
            Case::CheckFailure => {
                if n == 1 {
                    assert!(task.prompt.contains("both-intents"));
                }
                fs::write(readme, readme_with("not fixed", "last"))?;
            }
            Case::CheckTimeout => {
                let text = if n == 0 { "slow-check" } else { "both intents" };
                fs::write(readme, readme_with(text, "last"))?;
            }
            Case::ManualRetry | Case::RetryProgress | Case::ResumeStopped => {
                let text = match n {
                    0 => "broken-lib::merge::keeps_ours",
                    1 => "broken-lib::merge::keeps_theirs",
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

    async fn find(&self, share: &str, ask: &PullRequestAsk) -> Result<Option<Opened>> {
        self.inner.find(share, ask).await
    }

    async fn status(&self, share: &str, number: u64) -> Result<Status> {
        let status = self.inner.status(share, number).await?;
        self.polled.fetch_add(1, Ordering::SeqCst);
        Ok(status)
    }

    async fn review_threads(
        &self,
        _share: &str,
        _id: &str,
        _history: bool,
    ) -> Result<Option<ReviewThreads>> {
        Ok((self.case == Case::WaitLoad).then(ReviewThreads::default))
    }

    async fn failed_check(
        &self,
        share: &str,
        number: u64,
        head: &str,
    ) -> Result<Option<FailedCheck>> {
        self.inner.failed_check(share, number, head).await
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
        Duration::from_millis(50)
    }

    fn maintenance_retry_delays(&self) -> [Duration; 2] {
        [Duration::from_secs(2), Duration::from_secs(3)]
    }

    fn maintenance_check_timeout(&self) -> Duration {
        if self.case == Case::CheckTimeout {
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
                "isCrossRepository": false
            }
        },
        "addComment": {"clientMutationId": null}
    }})
}

fn reply(gh: &Path, state: &str, mergeable: &str, base: &str, head: &str) {
    let answer = pull_reply(state, mergeable, base, head);
    fs::write(gh.join("answer.json"), answer.to_string()).unwrap();
}

fn reply_with_checks(gh: &Path, base: &str, head: &str, rollup: &str) {
    let mut answer = pull_reply("OPEN", "MERGEABLE", base, head);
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

fn with_fake_gh_run(test: &str, run: impl AsyncFnOnce(&Path)) {
    const DIR: &str = "PROOFKIN_TEST_UPDATE_GH_DIR";
    if let Some(gh) = std::env::var_os(DIR) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(Path::new(&gh)));
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let gh = tmp.path();
    let fake = gh.join(if cfg!(windows) { "gh.cmd" } else { "gh" });
    let script = if cfg!(windows) {
        r#"@echo off
if "%~1"=="auth" (
  echo fake-token
  exit /b 0
)
if "%~1"=="pr" if "%~2"=="create" (
  echo %~8 >> "%~dp0created-branches.txt"
  findstr "^" >> "%~dp0pr-bodies.txt"
  type "%~dp0create-url.txt"
  exit /b 0
)
if "%~1"=="run" if "%~2"=="view" (
  echo fake CI failure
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
findstr "^" >> "%~dp0calls.jsonl"
echo. >> "%~dp0calls.jsonl"
type "%~dp0answer.json"
goto :eof
:refused_status
echo gh: Resource not accessible by integration (HTTP 403) 1>&2
exit 1
"#
    } else {
        r#"#!/bin/sh
case "$1" in
  auth) echo fake-token; exit 0 ;;
  run) [ "$2" = view ] || exit 1; echo 'fake CI failure'; exit 0 ;;
esac
cd "$(dirname "$0")" || exit 1
if [ "$1" = pr ] && [ "$2" = create ]; then
  echo "$8" >> created-branches.txt
  cat >> pr-bodies.txt
  cat create-url.txt
  exit $?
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
    let out = Command::envs(&mut child, [(DIR, gh), ("PROOFKIN_GH", fake.as_path())])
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
fn a_chained_feature_starts_at_the_merged_commit_and_opens_only_its_work() {
    with_fake_gh_run(
        "a_chained_feature_starts_at_the_merged_commit_and_opens_only_its_work",
        async |gh| run_chain(gh, true).await,
    );
}

#[test]
fn closing_a_pull_request_without_merging_skips_the_rest_of_the_chain() {
    with_fake_gh_run(
        "closing_a_pull_request_without_merging_skips_the_rest_of_the_chain",
        async |gh| run_chain(gh, false).await,
    );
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
        match self.calls.fetch_add(1, Ordering::SeqCst) {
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

async fn run_chain(gh: &Path, merge_first: bool) {
    let temp = tempfile::tempdir().unwrap();
    let (origin, seed, clone) = local_clones(temp.path());
    let initial = git(&clone, &["rev-parse", "HEAD"]);
    let pulls = test_pulls(temp.path(), &clone, Case::Clean);
    let model = Arc::new(ChainedFeatures::default());
    let mut worker = AgentConfig::new("worker", SecretKey::generate());
    worker.network = Network::Local;
    worker.worktrees_dir = temp.path().join("worktrees");
    worker.pulls = Some(pulls.clone());
    worker.executor = Some(model.clone());
    worker
        .shares
        .add_with("app", &clone, Access::Full, Default::default(), true)
        .unwrap();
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
        github: None,
        agents: Vec::new(),
    });
    let answer = pull_reply("OPEN", "UNKNOWN", &initial, &initial);
    fs::write(gh.join("answer.json"), answer.to_string()).unwrap();
    let url = answer["data"]["repository"]["pullRequests"]["nodes"][0]["url"]
        .as_str()
        .unwrap();
    fs::write(gh.join("create-url.txt"), url).unwrap();
    let (worker, _worker_events) = Agent::bind(worker).await.unwrap();
    let (boss, _boss_events) = Agent::bind(boss).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    wait_for(Case::Clean, "the peer handshake", || {
        !boss.peers().is_empty() && !worker.peers().is_empty()
    })
    .await;

    let plan = Plan::parse(concat!(
        "pause @worker:app Add pause\n",
        "review after pause approve @me Sign off on pause\n",
        "open-pr after review pr @worker:app reviewers=none update=off comments=off ci=off\n",
        "control after open-pr @worker:app Add control\n",
        "review-control after control approve @me Sign off on control\n",
        "open-pr-control after review-control pr @worker:app ",
        "reviewers=none update=off comments=off ci=off",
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
            let states = run_plan(&boss, &SquadStore::default(), &plan, |step, state| {
                if let StepState::Running {
                    progress: Some(progress),
                    ..
                } = state
                {
                    if progress.phase == Phase::PullRequest && progress.text.contains("is open") {
                        let _ = opened.send(step.to_owned());
                    }
                    if step == "control" {
                        control_progress.push(progress.text.clone());
                    }
                }
            })
            .await;
            (states, control_progress)
        })
    };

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

fn test_pulls(home: &Path, clone: &Path, case: Case) -> Arc<FastPulls> {
    let mut profile = Profile::open_in(home, "worker").unwrap();
    profile.config.github = Some(GithubAuth::Gh {
        user: "worker".into(),
        host: "github.com".into(),
    });
    profile.save().unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: clone.to_owned(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    Arc::new(FastPulls {
        inner: ProfilePulls::new(profile),
        case,
        polled: AtomicUsize::new(0),
        commented: AtomicUsize::new(0),
    })
}

async fn run_case(gh: &Path, case: Case) {
    let temp = tempfile::tempdir().unwrap();
    let (origin, seed, clone) = local_clones(temp.path());
    let initial = git(&clone, &["rev-parse", "HEAD"]);
    let check = match case {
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
    let wt = Worktree::create(&clone, &temp.path().join("worktrees"), BRANCH)
        .await
        .unwrap();
    fs::write(wt.path.join("README.md"), readme_with("ours", "last")).unwrap();
    let (worked, patch) = wt.commit("Signed work").await.unwrap();
    // The branch has an open PR before GitHub starts reporting conflicts. Start from it,
    // so the fake GitHub CLI only needs to accept stdin JSON, not multiline argv on Windows.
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
    record.checks.push(CheckResult {
        name: CHECK.into(),
        command: check.into(),
        exit_code: Some(0),
        passed: true,
        millis: 1,
        output: String::new(),
    });
    let record = record.sign("Signed work", &worker_key);
    let note = serde_json::to_string(&record).unwrap();
    wt.note(&signed, &note).await.unwrap();
    drop(wt);

    let pulls = test_pulls(&home, &clone, case);
    let resolver = Arc::new(Resolver {
        case,
        gh: gh.to_owned(),
        calls: AtomicUsize::new(0),
        finish_ci: Notify::new(),
    });
    let mut worker = AgentConfig::new("worker", worker_key);
    worker.network = Network::Local;
    worker.worktrees_dir = temp.path().join("maintenance");
    worker.pulls = Some(pulls.clone());
    if !matches!(case, Case::NoModel | Case::Clean) {
        worker.executor = Some(resolver.clone());
    }
    worker
        .shares
        .add_with(
            "app",
            &clone,
            Access::Full,
            [(CHECK.to_owned(), check.to_owned())].into(),
            true,
        )
        .unwrap();
    worker
        .shares
        .set_pull_requests("app", true, case == Case::WaitLoad)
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
        github: None,
        agents: Vec::new(),
    });

    fs::write(gh.join("calls.jsonl"), "").unwrap();
    fs::write(gh.join("statuses.jsonl"), "").unwrap();
    if case == Case::StatusRefused {
        fs::write(gh.join("refuse-status"), "").unwrap();
    }
    if case == Case::WaitLoad {
        let mut unopened = pull_reply("OPEN", "UNKNOWN", &initial, &signed);
        unopened["data"]["repository"]["pullRequests"]["nodes"] = json!([]);
        fs::write(gh.join("answer.json"), unopened.to_string()).unwrap();
    } else {
        reply(gh, "OPEN", "UNKNOWN", &initial, &signed);
    }
    let (worker, _worker_events) = Agent::bind(worker).await.unwrap();
    let (boss, _boss_events) = Agent::bind(boss).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    wait_for(case, "the peer handshake", || {
        !boss.peers().is_empty() && !worker.peers().is_empty()
    })
    .await;
    let mut task = LlmTask::new(Provider::Copilot, "Open the pull request").in_share("app");
    task.pull_request = Some(Box::new(PullRequestAsk {
        branch: BRANCH.into(),
        commit: signed.clone(),
        title: "Signed work".into(),
        signoffs: Vec::new(),
        reviewers: Vec::new(),
        update_off: case == Case::Off,
        comments_off: true,
        ci_off: false,
        draft: false,
        retry_profile: None,
    }));
    let original_ask = task.clone();
    let pending = boss
        .send_task(
            worker.id(),
            task,
            Some(Origin {
                run: matches!(
                    case,
                    Case::ManualRetry | Case::RetryProgress | Case::ResumeStopped
                )
                .then(|| RUN.to_owned()),
                step: Some("ship".into()),
                task: None,
            }),
        )
        .unwrap();
    let task = tokio::spawn(async move {
        let mut progress = Vec::new();
        let done = pending.finish(|p| progress.push(p)).await.unwrap();
        (done, progress)
    });
    let polled = || pulls.polled.load(Ordering::SeqCst);
    let commented = || pulls.commented.load(Ordering::SeqCst);
    if case == Case::WaitLoad {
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
        wait_for(
            case,
            "the PR to wait on GitHub again after fixing CI",
            || commented() > 0 && load_is(0, github),
        )
        .await;
        let head = bare_git(&origin, &["rev-parse", BRANCH]);
        assert_ne!(head, signed, "the CI fix was pushed");

        reply(gh, "MERGED", "MERGEABLE", &initial, &head);
        let (done, progress) = timeout(wait(), task).await.unwrap().unwrap();
        assert!(done.ok, "{}", done.output);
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

    let main = if case == Case::Clean {
        readme_with("original", "new last")
    } else {
        readme_with("theirs", "last")
    };
    commit(&seed, "README.md", &main, "Base moves");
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
        Case::Clean | Case::Resolved | Case::StaleBase | Case::StatusRefused | Case::CheckTimeout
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
            Case::Resolved | Case::StaleBase | Case::StatusRefused | Case::CheckTimeout => {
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
        assert_eq!(
            bare_git(&origin, &["show", "-s", "--format=%P", &head]),
            format!("{signed} {base}")
        );
        assert_eq!(
            bare_git(&origin, &["show", "-s", "--format=%s", &head]),
            format!("Merge main into {BRANCH}")
        );
        let file = bare_git(&origin, &["show", &format!("{head}:README.md")]);
        if case == Case::Clean {
            assert!(
                file.starts_with("ours") && file.ends_with("new last"),
                "{file}"
            );
            assert!(posted[0].contains("cleanly and pushed"), "{posted:?}");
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
            Case::Resolved | Case::StaleBase | Case::StatusRefused | Case::Retargeted => 1,
            Case::Markers
            | Case::CheckFailure
            | Case::CheckTimeout
            | Case::ManualRetry
            | Case::RetryProgress
            | Case::ResumeStopped
            | Case::RetryOnNewBase
            | Case::RetryOnNewHead => 2,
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
                },
            ),
            (
                "ship".to_owned(),
                StepState::Cancelled {
                    peer: Some("worker".into()),
                    by: "boss".into(),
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
        wait_for(case, "the resumed step to update its original PR", || {
            commented() == 2
        })
        .await;
        let retried = bare_git(&origin, &["rev-parse", BRANCH]);
        assert_eq!(
            bare_git(&origin, &["show", "-s", "--format=%P", &retried]),
            format!("{signed} {base}")
        );
        reply(gh, "MERGED", "UNKNOWN", &base, &retried);
        let answer = timeout(wait(), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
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
        assert_eq!(resolver.calls.load(Ordering::SeqCst), 3);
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
            body.contains("Attempt 2: checks failed: `both-intents` (`lib::merge::keeps_theirs`)"),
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
        assert_eq!(resolver.calls.load(Ordering::SeqCst), 3);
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
            [Some(1), Some(2)],
            "the step waits only after both attempts fail",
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
                | Case::RetryOnNewHead => 2,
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
        assert!(
            updates.iter().any(|text| text.contains("and pushed")),
            "{updates:?}"
        );
    } else {
        assert!(
            updates
                .iter()
                .any(|text| text.contains("they need resolving by hand")),
            "{updates:?}"
        );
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
            | Case::StaleBase
            | Case::StatusRefused
            | Case::Retargeted
            | Case::RetryOnNewHead => 1,
            Case::CheckFailure | Case::CheckTimeout => 2,
            Case::ManualRetry | Case::RetryProgress => 3,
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
