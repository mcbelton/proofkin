//! Azure Repos behind the pull requests' seam (#1396, part 2): a plan's pull request step on a
//! repository on Azure Repos, against a fake Azure CLI (`tests/fixtures/azure_repos_az.cjs`,
//! run as `PROOFKIN_AZ`, as the other tests run their fake gh as `PROOFKIN_GH`) and a real
//! local git remote standing in for the repository.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use async_trait::async_trait;
use common::wait;
use proofkin::audit::AuditLog;
use proofkin::evidence::{CheckResult, Evidence, EvidenceKind};
use proofkin::github::{
    ActionsStatus, CiNotStarted, CloneUpdate, GithubCredentials, Repo, RepoStore, TaskBase,
};
use proofkin::plan::{
    NamedWorkItem, Plan, RunContext, SquadStore, StepState, merge_queue, run_plan_with,
};
use proofkin::profile::{CopilotAuth, PlanMerge};
use proofkin::project::StepRepo;
use proofkin::pulls::approval_need::ApprovalFacts;
use proofkin::pulls::merge_rules::MergeRules;
use proofkin::pulls::{
    Asked, ChecksWait, CiLog, CommitStatus, CopilotReview, FailedCheck, LogWait, MergedPullRequest,
    Opened, ProfilePulls, PullRequestAsk, PullRequests, Review, ReviewThreads, Status, approvals,
    body,
};
use proofkin::repo_account::{Cli, OsCredentialStore, RepoAccount, RepoRef};
use proofkin::tracker;
use proofkin::worktree::Worktree;
use proofkin::{
    Access, Agent, AgentConfig, Executor, LlmTask, Network, Profile, Provider, Ran, SecretKey,
    TaskContext, TrustedPeer,
};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

const BRANCH: &str = "p2p/boss/1";
/// The account the fake az has signed in: the worker's and the boss's.
const USER: &str = "worker@example.com";
/// A reviewer whose comments the folder's review rounds act on, by their Azure DevOps name.
const REVIEWER: &str = "reviewer@example.com";
/// The folder's check, which the signed work ran: the README keeps valid text.
const CHECK: &str = "keeps-valid-text";

/// `PROOFKIN_AZ` is the process's: one test at a time points it at its fake.
static FAKE_AZ: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn git(dir: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir);
    run_git(cmd, args)
}

/// git in the bare repository `dir`, named explicitly (some machines set
/// `safe.bareRepository=explicit`).
fn bare_git(dir: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    cmd.arg("--git-dir").arg(dir);
    run_git(cmd, args)
}

fn run_git(mut cmd: Command, args: &[&str]) -> String {
    let out = cmd
        .args(["-c", "user.name=test", "-c", "user.email=test@test"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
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

/// The fake az in `dir`, with its state there: a launcher that runs the fixture with node.
fn fake_az(dir: &Path) -> PathBuf {
    let script = dir.join("fake-az.cjs");
    fs::write(&script, include_str!("fixtures/azure_repos_az.cjs")).unwrap();
    let (name, launcher) = if cfg!(windows) {
        (
            "az.cmd",
            format!("@echo off\r\nnode \"{}\" %*\r\n", script.display()),
        )
    } else {
        (
            "az",
            format!("#!/bin/sh\nexec node '{}' \"$@\"\n", script.display()),
        )
    };
    let fake = dir.join(name);
    fs::write(&fake, launcher).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fake
}

fn lines(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Every file under `dir`, as text.
fn all_text(dir: &Path) -> String {
    let mut text = String::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            text.push_str(&all_text(&path));
        } else {
            // A file another process holds open on Windows reads as empty.
            text.push_str(&String::from_utf8_lossy(
                &fs::read(&path).unwrap_or_default(),
            ));
        }
    }
    text
}

/// [`ProfilePulls`], asking about its pull request at once rather than every minute, and checking
/// its link to its run's Azure Boards work item every `.1`, when it says, while no branch policy
/// waits for the link. Everything else goes through it, as on a real agent.
struct FastPulls(ProfilePulls, Option<Duration>);

#[async_trait]
impl PullRequests for FastPulls {
    async fn open(
        &self,
        share: &str,
        ask: &PullRequestAsk,
        issues: &[String],
        asked: &Asked,
    ) -> Result<Opened> {
        self.0.open(share, ask, issues, asked).await
    }

    async fn find(&self, share: &str, ask: &PullRequestAsk) -> Result<Option<Opened>> {
        self.0.find(share, ask).await
    }

    async fn status(&self, share: &str, number: u64) -> Result<Status> {
        self.0.status(share, number).await
    }

    async fn update_description(
        &self,
        share: &str,
        number: u64,
        head: &body::HeadChecks,
    ) -> Result<body::Update> {
        self.0.update_description(share, number, head).await
    }

    async fn merged_evidence(
        &self,
        share: &str,
        number: u64,
        branch: &str,
    ) -> Result<Option<MergedPullRequest>> {
        self.0.merged_evidence(share, number, branch).await
    }

    async fn review_threads(
        &self,
        share: &str,
        id: &str,
        history: bool,
    ) -> Result<Option<ReviewThreads>> {
        self.0.review_threads(share, id, history).await
    }

    async fn failed_check(
        &self,
        share: &str,
        number: u64,
        head: &str,
        labels: &[String],
    ) -> Result<Option<FailedCheck>> {
        self.0.failed_check(share, number, head, labels).await
    }

    async fn ci_log(
        &self,
        share: &str,
        check: &FailedCheck,
        wait: &LogWait<'_>,
    ) -> Result<Option<CiLog>> {
        self.0.ci_log(share, check, wait).await
    }

    async fn cancel_ci(&self, share: &str, number: u64, head: &str) -> Result<usize> {
        self.0.cancel_ci(share, number, head).await
    }

    async fn has_workflows(&self, share: &str) -> Result<bool> {
        self.0.has_workflows(share).await
    }

    async fn ci_not_started(
        &self,
        share: &str,
        number: u64,
        head: &str,
        waited: Duration,
        wait: Duration,
    ) -> Result<Option<CiNotStarted>> {
        self.0
            .ci_not_started(share, number, head, waited, wait)
            .await
    }

    async fn queue_ci(
        &self,
        share: &str,
        number: u64,
        found: &CiNotStarted,
    ) -> Result<Option<String>> {
        self.0.queue_ci(share, number, found).await
    }

    async fn actions_status(&self, share: &str) -> Result<Option<ActionsStatus>> {
        self.0.actions_status(share).await
    }

    async fn copilot_review(
        &self,
        share: &str,
        number: u64,
        head: Option<&str>,
        boss_asks: bool,
    ) -> Result<(CopilotReview, Option<String>)> {
        self.0.copilot_review(share, number, head, boss_asks).await
    }

    async fn copilot_reviewed(
        &self,
        share: &str,
        id: &str,
        review: &CopilotReview,
    ) -> Result<bool> {
        self.0.copilot_reviewed(share, id, review).await
    }

    async fn mark_ready(&self, share: &str, id: &str) -> Result<()> {
        self.0.mark_ready(share, id).await
    }

    async fn reply_to_review(&self, share: &str, thread: &str, body: &str) -> Result<()> {
        self.0.reply_to_review(share, thread, body).await
    }

    async fn resolve_review(&self, share: &str, thread: &str) -> Result<()> {
        self.0.resolve_review(share, thread).await
    }

    async fn merge_repository(&self, share: &str) -> Result<(Repo, GithubCredentials)> {
        self.0.merge_repository(share).await
    }

    async fn comment(&self, share: &str, id: &str, body: &str) -> Result<()> {
        self.0.comment(share, id, body).await
    }

    async fn set_commit_status(
        &self,
        share: &str,
        commit: &str,
        state: CommitStatus,
        description: &str,
    ) -> Result<()> {
        self.0
            .set_commit_status(share, commit, state, description)
            .await
    }

    async fn request_reviews(&self, share: &str, number: u64, logins: &[String]) -> Vec<Review> {
        self.0.request_reviews(share, number, logins).await
    }

    async fn add_labels(&self, share: &str, number: u64, labels: &[String]) -> Result<()> {
        self.0.add_labels(share, number, labels).await
    }

    async fn link_work_item(&self, share: &str, number: u64, item: &NamedWorkItem) -> Result<bool> {
        self.0.link_work_item(share, number, item).await
    }

    async fn approval_policy(
        &self,
        share: &str,
        number: u64,
        base: &str,
    ) -> Result<Option<approvals::Policy>> {
        self.0.approval_policy(share, number, base).await
    }

    async fn merge_rules(&self, share: &str, base: &str) -> Result<Option<MergeRules>> {
        self.0.merge_rules(share, base).await
    }

    async fn approval_reviews(&self, share: &str, number: u64) -> Result<approvals::PullReviews> {
        self.0.approval_reviews(share, number).await
    }

    async fn approval_facts(
        &self,
        share: &str,
        number: u64,
        owners_on: Option<&str>,
    ) -> Result<ApprovalFacts> {
        self.0.approval_facts(share, number, owners_on).await
    }

    async fn request_review(
        &self,
        share: &str,
        number: u64,
        reviewer: &approvals::Reviewer,
    ) -> Result<()> {
        self.0.request_review(share, number, reviewer).await
    }

    async fn update(&self, share: &str, max_age: Duration) -> Result<CloneUpdate> {
        self.0.update(share, max_age).await
    }

    async fn task_base(&self, share: &str, base: &str) -> Result<TaskBase> {
        self.0.task_base(share, base).await
    }

    fn poll(&self) -> Duration {
        Duration::from_millis(20)
    }

    /// A build validation no build of was queued counts as CI that didn't start after 3 s,
    /// not 10 minutes.
    fn ci_start_wait(&self) -> Duration {
        Duration::from_secs(3)
    }

    fn work_item_check(&self) -> Duration {
        self.1.unwrap_or_else(|| self.0.work_item_check())
    }

    fn rate_notice(&self) -> Option<String> {
        self.0.rate_notice()
    }
}

/// A model that, asked to address review threads, fixes the README for each and says so.
#[derive(Default)]
struct FixingModel {
    rounds: AtomicUsize,
    /// The threads each round was shown.
    shown: Mutex<Vec<Value>>,
}

#[async_trait]
impl Executor for FixingModel {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
        self.rounds.fetch_add(1, Ordering::SeqCst);
        let (_, threads) = task
            .prompt
            .split_once("pull request review threads\">")
            .context("the model was asked for something other than a review round")?;
        let (threads, _) = threads.split_once("</external_content>").unwrap();
        let threads: Value = serde_json::from_str(threads.trim())?;
        fs::write(ctx.workspace.join("README.md"), "valid reviewed work\n")?;
        let answers: Vec<Value> = threads
            .as_array()
            .unwrap()
            .iter()
            .map(|thread| {
                json!({
                    "thread_id": thread["id"],
                    "answer": "fixed",
                    "reply": "The README says what the app does.",
                })
            })
            .collect();
        self.shown.lock().unwrap().push(threads);
        Ok(Ran::new(
            json!(answers).to_string(),
            Some("fake-model".into()),
        ))
    }
}

/// A model that, asked to fix a failed CI check, makes the README's text valid and says so.
#[derive(Default)]
struct CiFixingModel {
    /// The prompt of each round.
    shown: Mutex<Vec<String>>,
}

#[async_trait]
impl Executor for CiFixingModel {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
        if !task.prompt.contains("## Fix a failing pull request check") {
            anyhow::bail!("the model was asked for something other than a CI fix");
        }
        self.shown.lock().unwrap().push(task.prompt.clone());
        fs::write(ctx.workspace.join("README.md"), "valid work CI passes\n")?;
        Ok(Ran::new(
            "Reason: the README check failed on the app's description; it is valid now.".to_owned(),
            Some("fake-model".into()),
        ))
    }
}

/// A model that does what a step asks, changing nothing, and says so.
struct DoingModel;

#[async_trait]
impl Executor for DoingModel {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, _task: &LlmTask, _ctx: &TaskContext) -> Result<Ran> {
        Ok(Ran::new(
            "Said hello.".to_owned(),
            Some("fake-model".into()),
        ))
    }
}

/// The review threads in a model's `prompt`, in the envelope whose source ends with `source`.
fn prompt_threads(prompt: &str, source: &str) -> Result<Vec<Value>> {
    let (_, threads) = prompt
        .split_once(&format!("{source}\">"))
        .with_context(|| format!("the model wasn't shown {source}"))?;
    let (threads, _) = threads.split_once("</external_content>").unwrap();
    Ok(serde_json::from_str(threads.trim())?)
}

/// A model that, asked to address review threads, changes nothing and declines each.
#[derive(Default)]
struct DecliningModel {
    rounds: AtomicUsize,
}

#[async_trait]
impl Executor for DecliningModel {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> Result<Ran> {
        self.rounds.fetch_add(1, Ordering::SeqCst);
        let threads = prompt_threads(&task.prompt, "pull request review threads")?;
        let answers: Vec<Value> = threads
            .iter()
            .map(|thread| {
                json!({
                    "thread_id": thread["id"],
                    "answer": "declined",
                    "reply": "The README says what it must.",
                })
            })
            .collect();
        Ok(Ran::new(
            json!(answers).to_string(),
            Some("fake-model".into()),
        ))
    }
}

/// The boss's model, asked to review the threads a round declined: it upholds each, and keeps
/// what it was asked.
#[derive(Default)]
struct UpholdingBoss {
    prompts: Mutex<Vec<String>>,
}

#[async_trait]
impl Executor for UpholdingBoss {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> Result<Ran> {
        self.prompts.lock().unwrap().push(task.prompt.clone());
        let threads = prompt_threads(&task.prompt, "Azure DevOps declined review threads")?;
        let answers: Vec<Value> = threads
            .iter()
            .map(|thread| {
                json!({
                    "thread_id": thread["id"],
                    "decision": "uphold",
                    "reason": "The README is the app's own.",
                })
            })
            .collect();
        Ok(Ran::new(
            json!(answers).to_string(),
            Some("boss-reviewer-v2".into()),
        ))
    }
}

fn trusted(name: &str, id: iroh::EndpointId, delegates: bool, shares: Vec<String>) -> TrustedPeer {
    TrustedPeer {
        name: name.into(),
        id,
        addrs: Default::default(),
        can_delegate: delegates,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: if delegates { 10 } else { 0 },
        access: if delegates {
            Access::Full
        } else {
            Access::ReadOnly
        },
        shares,
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    }
}

/// Azure Repos' acme/app/app, standing in as a local bare repository with its clone, the
/// signed work on the task branch, the boss's and the worker's profiles, and the fake az.
struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    /// The fake az's folder: its state and what it recorded.
    az: PathBuf,
    origin: PathBuf,
    clone: PathBuf,
    repo: RepoRef,
    boss_profile: Profile,
    boss_key: SecretKey,
    worker_profile: Profile,
    worker_key: SecretKey,
    signed: String,
    record: Evidence,
    /// What step `make`, the signed work, reports.
    report: String,
    /// The folder's checks: [`CHECK`] and its command.
    checks: BTreeMap<String, String>,
}

impl World {
    /// The repository, with the signed work (which ran [`CHECK`]) and the fake az's `state`
    /// (`origin` and `user` added). The worker's owner connected the repository, by its Azure
    /// Repos URL, to az's sign-in.
    async fn new(mut state: Value) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_owned();
        let az = root.join("az");
        fs::create_dir_all(&az).unwrap();
        let fake = fake_az(&az);
        // Under FAKE_AZ: no other test reads the variable meanwhile.
        unsafe { std::env::set_var("PROOFKIN_AZ", &fake) };

        let origin = root.join("origin.git");
        let clone = root.join("clone");
        let path = |p: &Path| p.to_str().unwrap().to_owned();
        git(
            &root,
            &[
                "init",
                "-q",
                "--bare",
                "--initial-branch=main",
                &path(&origin),
            ],
        );
        git(&root, &["clone", "-q", &path(&origin), &path(&clone)]);
        git(&clone, &["config", "core.autocrlf", "false"]);
        fs::write(clone.join("README.md"), "base\n").unwrap();
        git(&clone, &["add", "README.md"]);
        git(&clone, &["commit", "-qm", "Base"]);
        git(&clone, &["push", "-q", "origin", "HEAD:refs/heads/main"]);

        let home = root.join("home");
        let boss_profile = Profile::open_in(&home.join("profiles"), "boss").unwrap();
        boss_profile.save().unwrap();
        let boss_key = boss_profile.identity().unwrap();
        let worker_key = SecretKey::generate();
        let command = if cfg!(windows) {
            "findstr /c:valid README.md"
        } else {
            "grep -F valid README.md"
        };
        let wt = Worktree::create(&clone, &root.join("worktrees"), BRANCH)
            .await
            .unwrap();
        fs::write(wt.path.join("README.md"), "valid signed work\n").unwrap();
        let (work, _) = wt.commit("Signed work").await.unwrap();
        let signed = work.commit.clone().unwrap();
        let mut record = Evidence::new(
            EvidenceKind::Task,
            "worker",
            worker_key.public(),
            boss_key.public(),
            1,
        );
        record.git = Some(work);
        record.provider = Some(Provider::Copilot);
        record.checks.push(CheckResult {
            name: CHECK.into(),
            command: command.into(),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1,
            output: String::new(),
            cost: None,
        });
        let record = record.sign("Signed work", &worker_key);
        wt.note(&signed, &serde_json::to_string(&record).unwrap())
            .await
            .unwrap();
        drop(wt);

        state["user"] = json!(USER);
        state["origin"] = json!(origin);
        fs::write(az.join("state.json"), state.to_string()).unwrap();
        let worker_profile = Profile::open_in(&home.join("profiles"), "worker").unwrap();
        worker_profile.save().unwrap();
        let repo = RepoRef::from_remote("https://dev.azure.com/acme/app/_git/app").unwrap();
        assert_eq!(
            (repo.host.as_str(), repo.slug.as_str()),
            ("dev.azure.com", "acme/app/app")
        );
        let world = Self {
            _tmp: tmp,
            root,
            az,
            origin,
            clone,
            repo,
            boss_profile,
            boss_key,
            worker_profile,
            worker_key,
            signed,
            record,
            report: "Signed work".into(),
            checks: [(CHECK.to_owned(), command.to_owned())].into(),
        };
        world.connect(&world.worker_profile).await;
        world
    }

    /// Connects the repository in `profile` to az's sign-in, as its owner does.
    async fn connect(&self, profile: &Profile) {
        proofkin::repo_account::connect(
            &profile.dir,
            &self.repo,
            RepoAccount::AzLogin { user: USER.into() },
            None,
            &OsCredentialStore::new(profile.clone()),
            &Cli::az(),
        )
        .await
        .unwrap();
    }

    /// The fake az's state now.
    fn state(&self) -> Value {
        serde_json::from_str(&fs::read_to_string(self.az.join("state.json")).unwrap()).unwrap()
    }

    /// Waits until `now` holds of the fake az's state, then changes it with `change`, as a
    /// person's change in Azure DevOps lands between az's calls: holding the lock each call
    /// holds while it reads and writes the state, so that no call undoes it.
    async fn change_once(&self, now: impl Fn(&Value) -> bool, change: impl FnOnce(&mut Value)) {
        let (lock, path) = (self.az.join("state.lock"), self.az.join("state.json"));
        let mut change = Some(change);
        timeout(wait(), async {
            loop {
                match fs::File::create_new(&lock) {
                    Ok(mut held) => {
                        held.write_all(std::process::id().to_string().as_bytes())
                            .unwrap();
                        drop(held);
                        let mut state: Value =
                            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
                        let changes = now(&state);
                        if changes {
                            change.take().unwrap()(&mut state);
                            fs::write(&path, state.to_string()).unwrap();
                        }
                        fs::remove_file(&lock).unwrap();
                        if changes {
                            return;
                        }
                    }
                    // A call holds it, or lets go of it: Windows refuses a file being deleted.
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::AlreadyExists
                                | std::io::ErrorKind::PermissionDenied
                        ) => {}
                    Err(e) => panic!("taking the fake az's lock: {e}"),
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the fake az's state didn't get there");
    }

    /// The signed work's pull request, opened before the plan runs: the step's branch pushed
    /// at the signed work, and pull request 7 from it into main, which Azure DevOps merged with
    /// main's tip, in the fake az's state. Main's tip.
    fn open_pull_request(&self) -> String {
        git(&self.clone, &["push", "-q", "origin", BRANCH]);
        let main = bare_git(&self.origin, &["rev-parse", "refs/heads/main"]);
        let mut state = self.state();
        state["prs"] = json!([{
            "pullRequestId": 7,
            "status": "active",
            "isDraft": false,
            "title": "Signed work",
            "sourceRefName": format!("refs/heads/{BRANCH}"),
            "targetRefName": "refs/heads/main",
            "lastMergeSourceCommit": { "commitId": self.signed },
            "lastMergeTargetCommit": { "commitId": main },
            "mergeStatus": "succeeded",
            "repository": { "name": "app", "project": { "name": "app" } },
            "createdBy": { "uniqueName": USER },
            "closedBy": null,
        }]);
        fs::write(self.az.join("state.json"), state.to_string()).unwrap();
        main
    }

    /// Moves main on in the repository, with a commit of its own file: main's tip.
    fn advance_main(&self) -> String {
        fs::write(self.clone.join("from-main.txt"), "main moved\n").unwrap();
        git(&self.clone, &["add", "from-main.txt"]);
        git(&self.clone, &["commit", "-qm", "Main moved"]);
        git(
            &self.clone,
            &["push", "-q", "origin", "HEAD:refs/heads/main"],
        );
        bare_git(&self.origin, &["rev-parse", "refs/heads/main"])
    }

    /// The worker, whose folder `app` is the repository's clone, linked as the repository on
    /// Azure Repos, taking pull request steps through [`ProfilePulls`]; `setup` sets it up
    /// further. Its machine is company-managed, as a work repository's folder needs (#2311).
    fn worker(&self, setup: impl FnOnce(&mut AgentConfig)) -> AgentConfig {
        let mut worker = AgentConfig::new("worker", self.worker_key.clone());
        worker.network = Network::Local;
        worker.worktrees_dir = self.root.join("maintenance");
        worker.device = proofkin::device::Facts {
            device: Some(proofkin::device::DeviceFact {
                management: proofkin::device::Management::Managed,
                source: proofkin::device::Source::Found,
            }),
            devbox: None,
        };
        let share = worker
            .shares
            .add_with("app", &self.clone, Access::Full, self.checks.clone(), true)
            .unwrap();
        RepoStore {
            repos: vec![Repo {
                name: share.name.clone(),
                slug: self.repo.slug.clone(),
                host: self.repo.host.clone(),
                path: share.path.clone(),
                branch: "main".into(),
            }],
        }
        .save(&self.worker_profile.repos_path())
        .unwrap();
        worker.repos_path = Some(self.worker_profile.repos_path());
        worker.pulls = Some(Arc::new(FastPulls(
            ProfilePulls::new(self.worker_profile.clone()),
            None,
        )));
        worker.shares.set_pull_requests("app", true, false).unwrap();
        worker.trust.allow(trusted(
            "boss",
            self.boss_key.public(),
            true,
            vec!["app".into()],
        ));
        setup(&mut worker);
        worker
    }

    /// Starts the boss and `worker`, and waits until the worker told the boss its folder is
    /// the repository on Azure Repos.
    async fn start(&self, worker: AgentConfig) -> (Agent, Agent) {
        self.start_with(worker, |_| {}).await
    }

    /// [`World::start`], the boss set up further by `setup`.
    async fn start_with(
        &self,
        worker: AgentConfig,
        setup: impl FnOnce(&mut AgentConfig),
    ) -> (Agent, Agent) {
        let mut boss = AgentConfig::new("boss", self.boss_key.clone());
        boss.network = Network::Local;
        boss.pull_retries = Some(self.boss_profile.clone());
        boss.task_ids = Some(self.boss_profile.task_ids_path());
        boss.trust.allow(trusted(
            "worker",
            worker.secret_key.public(),
            false,
            Vec::new(),
        ));
        setup(&mut boss);
        // Boxed: an agent's future is large in a debug build (#1532).
        let (worker, _worker_events) = Box::pin(Agent::bind(worker)).await.unwrap();
        let (boss, _boss_events) = Box::pin(Agent::bind(boss)).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();
        timeout(wait(), async {
            while !boss.peers().iter().any(|peer| {
                peer.shares.iter().any(|s| {
                    s.name == "app" && s.repo.as_deref() == Some("dev.azure.com/acme/app/app")
                })
            }) || boss.trusted().management_of("worker")
                != proofkin::device::Management::Managed
            {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the worker didn't advertise its folder's repository and its managed machine");
        (boss, worker)
    }

    /// Runs the plan of the signed work `make` and pull request step `ship` with `options`,
    /// for `boss`: the state of each step, and what the step said while it ran.
    async fn run(&self, boss: &Agent, options: &str) -> (BTreeMap<String, StepState>, Vec<String>) {
        let ship = format!("ship after make pr @worker:app {options}");
        let text = ["track: off", "make @worker:app Signed work", &ship].join("\n");
        self.run_plan(boss, &text, tracker::IssueRefs::default(), None)
            .await
    }

    /// Runs plan `text`, whose step `make` is the signed work, for `boss`, its steps' tasks
    /// carrying `issues`, tracked by `tracking` if it is: the state of each step, and what step
    /// `ship` said while it ran.
    async fn run_plan(
        &self,
        boss: &Agent,
        text: &str,
        issues: tracker::IssueRefs,
        tracking: Option<&tracker::Tracking>,
    ) -> (BTreeMap<String, StepState>, Vec<String>) {
        let ctx = RunContext {
            issues,
            ..RunContext::default()
        };
        self.run_plan_in(boss, text, ctx, tracking).await
    }

    /// [`World::run_plan`] in `ctx`, as the boss's owner runs it. What step `ship` said includes
    /// its card's note of its place in its merge queue, and the links of the merge rules its card
    /// names (#2496), and whose approval alone is missing, for which files (#4783).
    async fn run_plan_in(
        &self,
        boss: &Agent,
        text: &str,
        ctx: RunContext,
        tracking: Option<&tracker::Tracking>,
    ) -> (BTreeMap<String, StepState>, Vec<String>) {
        let plan = Plan::parse(text).unwrap();
        let mut ctx = RunContext {
            run_id: Some("azure-repos".into()),
            owner_profile: Some(self.boss_profile.clone()),
            ..ctx
        };
        ctx.resume.finished.insert(
            "make".into(),
            StepState::Done {
                peer: "worker".into(),
                output: self.report.clone(),
                evidence: Some(self.record.clone().sign(&self.report, &self.worker_key)),
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                // As a run keeps it: only a step known to have worked in the pull request's
                // repository writes its description (#4643).
                repo: Some(StepRepo {
                    host: Some(self.repo.host.clone()),
                    slug: self.repo.slug.clone(),
                }),
                handed_on_by: Vec::new(),
            },
        );
        let mut said = Vec::new();
        let states = timeout(
            wait(),
            Box::pin(run_plan_with(
                boss,
                &SquadStore::default(),
                &plan,
                &ctx,
                |step, state| {
                    if let Some(tracking) = tracking {
                        tracking.update(step, state);
                    }
                    if step == "ship"
                        && let StepState::Running {
                            progress: Some(progress),
                            ..
                        } = state
                    {
                        said.push(progress.text.clone());
                        said.extend(progress.merge_queue.clone());
                        said.extend(
                            progress
                                .merge_rules
                                .iter()
                                .flat_map(|rule| rule.links.iter().map(|link| link.url.clone())),
                        );
                        let approval = progress.approval.as_ref().and_then(|a| a.needed.as_ref());
                        said.extend(approval.map(|needed| {
                            let people = needed.people.iter().map(|p| p.name.as_str());
                            let people = people.collect::<Vec<_>>().join(", ");
                            format!("only {people} for {}", needed.folders.join(", "))
                        }));
                    }
                },
            )),
        )
        .await
        .expect("the plan didn't finish");
        (states, said)
    }

    /// Pushes `files` to the main branch from another clone: the worker's folder hasn't fetched
    /// them yet.
    fn push_to_main(&self, files: &[(&str, &str)]) {
        let other = self.root.join("other");
        git(
            &self.root,
            &[
                "clone",
                "-q",
                self.origin.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        for (path, text) in files {
            fs::create_dir_all(other.join(path).parent().unwrap()).unwrap();
            fs::write(other.join(path), text).unwrap();
        }
        git(&other, &["add", "."]);
        git(&other, &["commit", "-qm", "Add templates"]);
        git(&other, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
    }

    /// az's calls, by their command; each was made with az's own sign-in: no token reached
    /// it, on its command line or in a variable.
    fn commands(&self) -> Vec<String> {
        lines(&self.az.join("calls.jsonl"))
            .iter()
            .map(|call| {
                assert!(call["pat"].is_null(), "{call}");
                assert!(!call.to_string().contains("fake-aad-token"), "{call}");
                call["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|arg| arg.as_str().unwrap())
                    .take_while(|arg| !arg.starts_with('-'))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }
}

/// Issue #1396: a folder whose linked repository is on Azure Repos, connected to an
/// `az login` account, takes a plan's pull request step as a GitHub one does: its agent
/// pushes the signed work with the account, opens the pull request with `az repos pr create`
/// from the task branch into the repository's branch, with the step's title and description,
/// and follows it with `az repos pr show` until it completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plans_pull_request_step_on_an_azure_repos_repository_opens_its_pull_request_with_az() {
    let _az = FAKE_AZ.lock().await;
    let world = World::new(json!({ "prs": [], "completeOnShow": true })).await;
    // It runs no model: it serves its folder for the pull request step.
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    let (states, _) = world.run(&boss, "reviewers=none").await;
    let StepState::Done {
        output, verified, ..
    } = &states["ship"]
    else {
        panic!("{:?}", states["ship"]);
    };
    assert!(verified);
    assert!(
        output.starts_with(
            "Pull request #7 was merged: https://dev.azure.com/acme/app/_git/app/pullrequest/7"
        ),
        "{output}"
    );
    // The signed work was pushed with the account before az opened the pull request from it.
    assert_eq!(
        bare_git(
            &world.origin,
            &["rev-parse", &format!("refs/heads/{BRANCH}")]
        ),
        world.signed
    );
    let created = lines(&world.az.join("created.jsonl"));
    assert_eq!(created.len(), 1, "{created:?}");
    let pr = &created[0];
    assert_eq!(pr["sourceRefName"], format!("refs/heads/{BRANCH}"));
    assert_eq!(pr["targetRefName"], "refs/heads/main");
    assert_eq!(
        pr["lastMergeSourceCommit"]["commitId"],
        world.signed.as_str()
    );
    assert_eq!(pr["title"], "Signed work");
    let description = pr["description"].as_str().unwrap();
    assert!(
        description.contains("Opened by Proofkin for **boss**, as a pull request step"),
        "{description}"
    );
    let commands = world.commands();
    for wanted in [
        "repos show",
        "repos pr list",
        "repos pr create",
        "repos pr show",
    ] {
        assert!(commands.iter().any(|c| c == wanted), "{commands:?}");
    }
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Runs the plan of the signed work, reported as `report`, and its pull request step, in a
/// repository on Azure Repos whose main branch has `files`: the description its pull request was
/// opened with, and the pull request step's record.
async fn opened_with(files: &[(&str, &str)], report: &str) -> (String, String) {
    let mut world = World::new(json!({ "prs": [], "completeOnShow": true })).await;
    world.report = report.to_owned();
    if !files.is_empty() {
        world.push_to_main(files);
    }
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;
    let (states, _) = world.run(&boss, "reviewers=none").await;
    let StepState::Done { output, .. } = &states["ship"] else {
        panic!("{:?}", states["ship"]);
    };
    let created = lines(&world.az.join("created.jsonl"));
    assert_eq!(created.len(), 1, "{created:?}");
    let description = created[0]["description"].as_str().unwrap().to_owned();
    boss.shutdown().await;
    worker.shutdown().await;
    (description, output.clone())
}

/// Proofkin's part of `description`, which is all that follows `first` in it.
fn own_after<'a>(description: &'a str, first: &str) -> &'a str {
    let own = body::own_part(description).unwrap_or_else(|| panic!("{description}"));
    assert_eq!(description[..own.start].trim_end(), first);
    assert_eq!(own.end, description.trim_end().len(), "{description}");
    let own = &description[own];
    assert!(
        own.contains("Opened by Proofkin for **boss**") && own.contains("### Proof"),
        "{own}"
    );
    own
}

/// A step's result with a pull request description in it.
const REPORT: &str = "Did it.\n\n## Pull request description\n\nKeeps the text valid.\n\n### Why\
                      \n\nAsked for.\n\n## Log\n\nRan it.";

/// Issue #4643: on Azure Repos, a plan's pull request starts with the description its last model
/// step wrote, with a template in the repository or without; with neither, the description is
/// Proofkin's part alone, without marks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_plans_pull_request_starts_with_the_written_description() {
    let _az = FAKE_AZ.lock().await;
    let template = [(".azuredevops/pull_request_template.md", "The default one")];
    for files in [&template[..], &[][..]] {
        let (description, _) = opened_with(files, REPORT).await;
        own_after(
            &description,
            "Keeps the text valid.\n\n### Why\n\nAsked for.",
        );
    }
    let (description, record) = opened_with(&[], "Did it.").await;
    assert!(
        description.starts_with("Opened by Proofkin for **boss**"),
        "{description}"
    );
    assert!(
        !description.contains("proofkin:pull-request"),
        "{description}"
    );
    assert!(!record.contains("template"), "{record}");
}

/// Issue #4643: on Azure Repos, without a written description, a plan's pull request starts with
/// the template for its target branch, as the repository has it now, else the repository's
/// default one. Of several with no default one, none is used, and the step's record says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_plans_pull_request_starts_with_its_target_branchs_template() {
    let _az = FAKE_AZ.lock().await;
    let default = (
        "docs/pull_request_template.md",
        "## Default\n<!-- Fill in. -->",
    );
    let branch = (
        ".azuredevops/pull_request_template/branches/main.md",
        "## For main",
    );
    for (files, first) in [
        (&[default, branch][..], branch.1),
        (&[default][..], default.1),
    ] {
        let (description, record) = opened_with(files, "Did it.").await;
        own_after(&description, first);
        assert!(!record.contains("template"), "{record}");
    }
    let several = [
        (".azuredevops/pull_request_template/bug.md", "Bug"),
        (".azuredevops/pull_request_template/feature.md", "Feature"),
    ];
    let (description, record) = opened_with(&several, "Did it.").await;
    assert!(
        description.starts_with("Opened by Proofkin for **boss**"),
        "{description}"
    );
    assert!(
        record.contains(
            "; no pull request template was used: the repository has 2 to choose from \
             (`.azuredevops/pull_request_template/bug.md`, \
             `.azuredevops/pull_request_template/feature.md`) and no default one"
        ),
        "{record}"
    );
}

/// Issue #4643: on Azure Repos, a pull request step whose agent restarted after it opened the
/// pull request still says in its record that none of the repository's templates was used.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_step_that_finds_its_pull_request_open_still_says_no_template_was_used() {
    let _az = FAKE_AZ.lock().await;
    let world = World::new(json!({ "prs": [], "completeOnShow": true })).await;
    world.push_to_main(&[
        (".azuredevops/pull_request_template/bug.md", "Bug"),
        (".azuredevops/pull_request_template/feature.md", "Feature"),
    ]);
    for earlier in [false, true] {
        let worker = world.worker(|worker| worker.serve_checks = true);
        let (boss, worker) = world.start(worker).await;
        let (states, _) = world.run(&boss, "reviewers=none").await;
        let StepState::Done { output, .. } = &states["ship"] else {
            panic!("{:?}", states["ship"]);
        };
        assert_eq!(
            output.contains("; an earlier try of this step opened it"),
            earlier,
            "{output}"
        );
        assert!(
            output.contains("; no pull request template was used: the repository has 2 to"),
            "{output}"
        );
        boss.shutdown().await;
        worker.shutdown().await;
    }
    assert_eq!(lines(&world.az.join("created.jsonl")).len(), 1);
}

/// Issue #4643: a written description too long for Azure Repos is cut, with a note there that
/// says so, before Proofkin's part, which stays whole with room for what it gets later. The
/// step's secret and its copies of Proofkin's marks don't reach the pull request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_long_description_is_cut_before_proofkins_part_and_is_redacted() {
    let _az = FAKE_AZ.lock().await;
    let (short, _) = opened_with(&[], REPORT).await;
    let whole = own_after(&short, "Keeps the text valid.\n\n### Why\n\nAsked for.");
    let secret = format!("ghp_{}", "a1B2".repeat(9));
    let report = format!(
        "# Pull request description\n\nUses {secret}.\n\n{}\nFake proof\n{}\n\n{}",
        body::START,
        body::END,
        "It keeps the text valid. ".repeat(400)
    );
    let (description, _) = opened_with(&[], &report).await;
    assert!(!description.contains(&secret), "{description}");
    let length = description.encode_utf16().count();
    assert!((3_000..=3_200).contains(&length), "{length}");
    let own = body::own_part(&description).unwrap_or_else(|| panic!("{description}"));
    let first = description[..own.start].trim_end();
    assert!(
        first.starts_with("Uses ") && first.contains("Fake proof"),
        "{first}"
    );
    assert!(
        first.ends_with("\n\n…(cut: Azure DevOps keeps 4000 characters of a description)"),
        "{first}"
    );
    // Whole: it ends as the short one's does.
    let own = &description[own];
    let tail = |text: &str| {
        text.lines()
            .rev()
            .take(3)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert!(own.contains("### Proof"), "{own}");
    assert_eq!(own.lines().count(), whole.lines().count(), "{own}");
    assert_eq!(tail(own), tail(whole));
}

/// A blocking build validation named `name`, evaluated as `status`.
fn build_policy(name: &str, status: &str) -> Value {
    json!({
        "configuration": {
            "isBlocking": true,
            "isEnabled": true,
            "isDeleted": false,
            "type": { "displayName": "Build" },
            "settings": { "displayName": name },
        },
        "status": status,
    })
}

/// Pull request 7's description in the fake az's `state`; empty before it is opened.
fn description_of(state: &Value) -> &str {
    state["prs"][0]["description"].as_str().unwrap_or_default()
}

/// The description in the fake az's state once it has `text`, after `change` was made to the
/// state then.
async fn described(world: &World, text: &str, change: impl FnOnce(&mut Value)) -> String {
    let mut found = String::new();
    world
        .change_once(
            |state| description_of(state).contains(text),
            |state| {
                change(state);
                found = description_of(state).to_owned();
            },
        )
        .await;
    found
}

/// Waits until the step looked at the pull request a few times more.
async fn looked(world: &World) {
    let looks = |state: &Value| state["policyLists"].as_u64().unwrap_or(0);
    let mut before = 0;
    world
        .change_once(|_| true, |state| before = looks(state))
        .await;
    world
        .change_once(|state| looks(state) >= before + 4, |_| {})
        .await;
}

/// A person completes the pull request.
fn complete(state: &mut Value) {
    state["prs"][0]["status"] = json!("completed");
    state["prs"][0]["closedBy"] = json!({ "uniqueName": REVIEWER });
}

/// Follows the pull request of the signed work, reported as `report`, whose branch's build
/// validations `builds` run, while `person` acts in Azure DevOps: the step's record, what it
/// said while it ran, and the descriptions it gave the pull request once it was open.
async fn followed_with(
    builds: &[String],
    report: &str,
    person: impl AsyncFnOnce(&World),
) -> (String, Vec<String>, Vec<Value>) {
    let policies: Vec<Value> = builds.iter().map(|b| build_policy(b, "running")).collect();
    let mut world = World::new(json!({ "prs": [], "policies": policies })).await;
    world.report = report.to_owned();
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;
    let ((states, said), ()) = tokio::join!(
        world.run(&boss, "reviewers=none update=off ci=off"),
        person(&world)
    );
    let StepState::Done { output, .. } = &states["ship"] else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    boss.shutdown().await;
    worker.shutdown().await;
    let written = lines(&world.az.join("descriptions.jsonl"));
    (output.clone(), said, written)
}

/// Has every build validation in the fake az's `state` pass.
fn pass(state: &mut Value) {
    for policy in state["policies"].as_array_mut().unwrap() {
        policy["status"] = json!("approved");
    }
}

const NO_RESULT: &str = "no result from its checks yet.";

/// Issue #4643: a person edits the description of a plan's pull request on Azure Repos before
/// and after Proofkin's part. The step fills in its head commit's checks in that part alone:
/// the person's text stays byte for byte, and one marked part is left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_persons_edits_on_azure_repos_stay_as_the_head_commits_checks_are_filled_in() {
    let _az = FAKE_AZ.lock().await;
    let (_, _, written) = followed_with(&["CI".to_owned()], REPORT, async |world| {
        let edited = described(world, NO_RESULT, |state| {
            let text = description_of(state);
            assert!(
                text.contains(&format!(
                    "\n\n**Head commit** `{}`: {NO_RESULT}\n\n{}",
                    &world.signed[..12],
                    body::END
                )),
                "{text}"
            );
            let edited = format!("Read this first. \r\n\n{text}\r\n\r\n- [x] Tried it \n\n");
            state["prs"][0]["description"] = json!(edited);
            pass(state);
        })
        .await;
        let text = described(world, "its checks passed", |_| {}).await;
        assert_eq!(
            text,
            edited.replace(NO_RESULT, "its checks passed (`Build (CI)`).")
        );
        looked(world).await;
        assert_eq!(described(world, "", complete).await, text);
    })
    .await;
    // Its head commit, then its checks, and nothing more.
    assert_eq!(written.len(), 2, "{written:#?}");
}

/// Issue #4643: a description cut when its pull request was opened on Azure Repos still fits
/// once its head commit and the longest list of its checks are filled in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_description_cut_on_azure_repos_still_fits_with_its_head_commit_and_checks() {
    let _az = FAKE_AZ.lock().await;
    let report = format!(
        "## Pull request description\n\n{}",
        "It keeps the text valid. ".repeat(400)
    );
    let builds: Vec<String> = (0..7)
        .map(|n| format!("Build {n} of the whole solution on every platform it has"))
        .collect();
    let (record, _, _) = followed_with(&builds, &report, async |world| {
        let first = described(world, NO_RESULT, pass).await;
        let text = described(world, "its checks passed", complete).await;
        let cut = "…(cut: Azure DevOps keeps 4000 characters of a description)";
        assert!(text.contains(cut), "{text}");
        assert!(text.contains(" and 2 more)."), "{text}");
        assert!(text.encode_utf16().count() <= 4_000, "{text}");
        let own = body::own_part(&first).unwrap();
        assert!(text.starts_with(&first[..own.start]), "{text}");
    })
    .await;
    assert!(!record.contains("description wasn't updated"), "{record}");
}

/// Issue #4643: a person's text leaves no room for the checks of the head commit under Azure
/// Repos' limit. The description stays byte for byte as the person left it, the step goes on,
/// and its record says that it wasn't updated and why. Once the person makes room, it is
/// updated, and the record says nothing of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_description_without_room_on_azure_repos_stays_and_the_record_says_why() {
    let _az = FAKE_AZ.lock().await;
    let build = "Build the whole solution".to_owned();
    let result = format!("its checks passed (`Build ({build})`).");
    for makes_room in [false, true] {
        let mut head = String::new();
        let (record, said, written) =
            followed_with(std::slice::from_ref(&build), REPORT, async |world| {
                head = world.signed[..12].to_owned();
                let full = described(world, NO_RESULT, |state| {
                    let text = description_of(state);
                    let room = 4_000 - text.encode_utf16().count();
                    let edited = format!("{text}{}", "x".repeat(room));
                    state["prs"][0]["description"] = json!(edited);
                    pass(state);
                })
                .await;
                looked(world).await;
                if !makes_room {
                    assert_eq!(described(world, "", complete).await, full);
                    return;
                }
                let less = full.trim_end_matches('x').to_owned();
                described(world, "", |state| {
                    state["prs"][0]["description"] = json!(less);
                })
                .await;
                let text = described(world, &result, |_| {}).await;
                assert_eq!(text, less.replace(NO_RESULT, &result));
                looked(world).await;
                described(world, "", complete).await;
            })
            .await;
        let why = format!(
            "the pull request's description wasn't updated with its head commit `{head}` and its \
             checks: it would have {} characters, and Azure DevOps keeps 4000",
            4_000 + result.len() - NO_RESULT.len()
        );
        assert!(said.iter().any(|text| text.contains(&why)), "{said:#?}");
        assert_eq!(record.contains(&why), !makes_room, "{record}");
        assert_eq!(written.len(), 1 + usize::from(makes_room), "{written:#?}");
    }
}

/// Issue #1894: on Azure Repos, a plan's pull request step asks the Azure DevOps users its
/// `reviewers=` names by email, optional, or required with a `!` after the email, and tags its
/// pull request with its `labels=`, then the `pr_labels:` of the plan conventions of its
/// folder's repository, as the boss's clone of it has them. Its result says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_pull_request_step_asks_azure_devops_reviewers_and_tags_its_labels() {
    let _az = FAKE_AZ.lock().await;
    let world = World::new(json!({
        "prs": [],
        "completeOnShow": true,
        "users": [REVIEWER, "lead@example.com"],
    }))
    .await;
    let conventions = world.root.join("boss-clone");
    fs::create_dir_all(conventions.join(".proofkin")).unwrap();
    fs::write(
        conventions.join(".proofkin").join("plan-conventions.md"),
        "---\npr_labels: windows\n---\n",
    )
    .unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: world.repo.slug.clone(),
            host: world.repo.host.clone(),
            path: conventions,
            branch: "main".into(),
        }],
    }
    .save(&world.boss_profile.repos_path())
    .unwrap();
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    let options = format!("reviewers={REVIEWER},lead@example.com! labels=ci");
    let (states, _) = world.run(&boss, &options).await;
    let StepState::Done { output, .. } = &states["ship"] else {
        panic!("{:?}", states["ship"]);
    };
    assert!(
        output.contains(&format!(
            " Asked to review: {REVIEWER}, lead@example.com (required). Labeled: ci, windows."
        )),
        "{output}"
    );
    let pr = &world.state()["prs"][0];
    let reviewers: Vec<(&str, bool)> = pr["reviewers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["uniqueName"].as_str().unwrap(),
                r["isRequired"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(reviewers, [(REVIEWER, false), ("lead@example.com", true)]);
    let tags: Vec<&str> = pr["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tag| tag["name"].as_str().unwrap())
        .collect();
    assert_eq!(tags, ["ci", "windows"]);
    let commands = world.commands();
    assert_eq!(
        commands
            .iter()
            .filter(|c| *c == "repos pr reviewer add")
            .count(),
        2,
        "{commands:?}"
    );
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1894: on Azure Repos, a plan's pull request step whose pull request merged records
/// the Azure Pipelines builds it passed in its signed evidence, as a GitHub one records the
/// merged head's checks: each blocking build validation, with the merged head, its verdict and
/// how long its build took, read through the pull requests' seam (`az repos pr policy list`,
/// `az pipelines build show`). An optional build validation isn't one of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_merged_pull_requests_evidence_records_the_azure_pipelines_builds_it_passed()
 {
    let _az = FAKE_AZ.lock().await;
    let build = |name: &str, blocking: bool, status: &str, id: u64| {
        json!({
            "evaluationId": format!("{name}-evaluation"),
            "configuration": {
                "isBlocking": blocking,
                "isEnabled": true,
                "isDeleted": false,
                "type": {
                    "id": "0609b952-1397-4640-95ec-e00a01b2c241",
                    "displayName": "Build",
                },
                "settings": { "displayName": name },
            },
            "status": status,
            "context": { "buildId": id, "isExpired": false },
        })
    };
    let world = World::new(json!({
        "prs": [],
        "completeOnShow": true,
        "policies": [build("CI", true, "approved", 41), build("nightly", false, "rejected", 42)],
        "pipelines": { "41": { "show": {
            "status": "completed",
            "result": "succeeded",
            "startTime": "2026-12-08T10:00:00Z",
            "finishTime": "2026-12-08T10:07:30Z",
            "sourceBranch": "refs/pull/7/merge",
        }}},
    }))
    .await;
    // Azure Pipelines built the signed work's head.
    let mut state = world.state();
    state["pipelines"]["41"]["show"]["triggerInfo"] = json!({ "pr.sourceSha": world.signed });
    fs::write(world.az.join("state.json"), state.to_string()).unwrap();
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    let (states, said) = world.run(&boss, "reviewers=none").await;
    let StepState::Done {
        output,
        verified,
        evidence: Some(evidence),
        ..
    } = &states["ship"]
    else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(verified);
    assert!(
        output.starts_with("Pull request #7 was merged") && !output.contains("Couldn't verify"),
        "{output}"
    );
    evidence.verify_record().unwrap();
    let pull: &MergedPullRequest = evidence.pull_request.as_ref().expect("no builds recorded");
    assert_eq!(
        (pull.number, pull.head.as_str()),
        (7, world.signed.as_str())
    );
    let checks: Vec<(&str, bool, &str, Option<u64>)> = pull
        .checks
        .iter()
        .map(|check| {
            let name = check.name.as_str();
            (name, check.required, check.result.as_str(), check.millis)
        })
        .collect();
    assert_eq!(checks, [("Build (CI)", true, "SUCCESS", Some(450_000))]);
    let commands = world.commands();
    assert!(
        commands.iter().any(|c| c == "pipelines build show"),
        "{commands:?}"
    );
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1396: on Azure Repos, a plan's pull request step's review round answers a
/// reviewer's thread through the pull requests' seam, and the boss merges the pull request
/// itself once its blocking branch policy passes. The round's model fixes what the thread
/// asks; its agent pushes the fix with the account, replies in the thread and resolves it.
/// While the build policy runs the step waits for it; once it passes (part 3: the build
/// validation is the pull request's CI), the boss, through its own connected account, completes
/// the pull request at that head on CI without bypassing a policy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_review_round_answers_a_thread_and_the_boss_merges_once_the_policies_pass()
{
    let _az = FAKE_AZ.lock().await;
    let mut world = World::new(json!({
        "prs": [],
        // The reviewer's thread on the pull request the step opens (az numbers it 7).
        "threads": { "7": [{
            "id": 1,
            "status": "active",
            "isDeleted": false,
            "threadContext": { "filePath": "/README.md", "rightFileStart": { "line": 1 } },
            "comments": [{
                "id": 1,
                "parentCommentId": 0,
                "commentType": "text",
                "content": "Say what the app does.",
                "author": { "uniqueName": REVIEWER },
            }],
        }]},
        // A blocking build validation, running until it was listed 8 times; an optional one
        // that failed holds nothing.
        "policies": [
            {
                "configuration": {
                    "isBlocking": true,
                    "isEnabled": true,
                    "isDeleted": false,
                    "type": { "displayName": "Build" },
                    "settings": { "displayName": "CI" },
                },
                "status": "running",
            },
            {
                "configuration": {
                    "isBlocking": false,
                    "isEnabled": true,
                    "isDeleted": false,
                    "type": { "displayName": "Comment requirements" },
                    "settings": {},
                },
                "status": "rejected",
            },
        ],
        "policiesPassAfter": 8,
    }))
    .await;
    // The boss merges for its owner, with the account its owner connected the repository to.
    world.boss_profile.config.plan_merge = PlanMerge::Auto;
    world.boss_profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    let model = Arc::new(FixingModel::default());
    let worker = world.worker(|worker| {
        worker.executor = Some(model.clone());
        worker
            .shares
            .set_review_from("app", &[REVIEWER.to_owned()])
            .unwrap();
    });
    let (boss, worker) = world.start(worker).await;

    let (states, said) = world.run(&boss, "reviewers=none update=off ci=off").await;
    let StepState::Done {
        output, verified, ..
    } = &states["ship"]
    else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(verified);
    // It merged on CI, the build that passed, not on the folder's checks.
    assert!(
        output.starts_with(
            "Pull request #7 was merged: https://dev.azure.com/acme/app/_git/app/pullrequest/7"
        ) && !output.contains("This repository has no CI"),
        "{output}"
    );

    // One round, shown the reviewer's thread on its file and line.
    assert_eq!(model.rounds.load(Ordering::SeqCst), 1);
    let shown = model.shown.lock().unwrap()[0].clone();
    assert_eq!(shown.as_array().unwrap().len(), 1, "{shown}");
    assert_eq!(shown[0]["id"], "7:1");
    assert_eq!(shown[0]["path"], "README.md");
    assert_eq!(shown[0]["comments"][0]["body"], "Say what the app does.");
    // Its fix was pushed to the step's branch with the account.
    let head = bare_git(
        &world.origin,
        &["rev-parse", &format!("refs/heads/{BRANCH}")],
    );
    assert_ne!(head, world.signed);
    assert_eq!(
        bare_git(&world.origin, &["show", &format!("{head}:README.md")]),
        "valid reviewed work"
    );
    // It answered in the reviewer's thread, from the step's account, and resolved it.
    let state = world.state();
    let thread = &state["threads"]["7"][0];
    assert_eq!(thread["status"], "fixed", "{thread}");
    let reply = &thread["comments"][1];
    assert_eq!(reply["parentCommentId"], 1);
    assert_eq!(reply["author"]["uniqueName"], USER);
    let short = &head[..7];
    assert!(
        reply["content"].as_str().unwrap().contains(&format!(
            "Fixed in `{short}`: The README says what the app does."
        )),
        "{reply}"
    );

    // The step waited for the build, named as Azure DevOps' build validation policy (#2496);
    // the boss completed the pull request once it passed, at the reviewed head, without
    // bypassing a policy.
    assert!(
        said.iter()
            .any(|text| text.contains("build validation `CI` is still running")),
        "{said:#?}"
    );
    assert!(
        state["policyLists"].as_u64() >= state["policiesPassAfter"].as_u64(),
        "{state}"
    );
    let merges = lines(&world.az.join("merges.jsonl"));
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_eq!(
        merges[0]["lastMergeSourceCommit"]["commitId"],
        head.as_str()
    );
    assert!(merges[0]["bypassPolicy"].is_null(), "{}", merges[0]);
    let pr = &state["prs"][0];
    assert_eq!(pr["status"], "completed");
    assert_eq!(pr["closedBy"]["uniqueName"], USER);
    // The boss's audit names the Azure DevOps account it merged with.
    let audits = AuditLog::read(&world.boss_profile.audit_path(), 10).unwrap();
    assert!(
        audits.iter().any(|audit| audit.automatic_merge
            && audit.origin.as_deref().is_some_and(|text| text
                .contains("Azure DevOps account worker@example.com")
                && text.contains(&head))),
        "{audits:?}"
    );
    // No token reached the profiles' files or the clone's git configuration.
    for dir in [&world.boss_profile.dir, &world.worker_profile.dir] {
        assert!(
            !all_text(dir).contains("fake-aad-token"),
            "{}",
            dir.display()
        );
    }
    let config = fs::read_to_string(world.clone.join(".git").join("config")).unwrap();
    assert!(!config.contains("fake-aad-token"), "{config}");
    // Strict, the boss made sure the base hadn't moved since the build merged it.
    let commands = world.commands();
    for wanted in ["repos pr policy list", "repos ref list", "devops invoke"] {
        assert!(commands.iter().any(|c| c == wanted), "{commands:?}");
    }
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #2496: on Azure Repos, a blocking comment requirements policy keeps the pull request
/// waiting while a reviewer's thread is open, and the step names it as it names GitHub's rule,
/// with the thread's link, rather than "a rejected Azure DevOps branch policy". The boss never
/// bypasses it: the pull request completes only once a person resolved the thread and merged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_the_comment_requirements_policy_keeps_the_pull_request_waiting_and_is_named()
 {
    let _az = FAKE_AZ.lock().await;
    let comments = json!({
        "isBlocking": true,
        "isEnabled": true,
        "isDeleted": false,
        "type": {
            "id": "c6a1889d-b943-4856-b76f-9e46bb6b0df2",
            "displayName": "Comment requirements",
        },
        "settings": { "scope": [{ "refName": "refs/heads/main" }] },
    });
    let world = World::new(json!({
        "prs": [],
        // A reviewer's thread the step's rounds don't act on: a person resolves it.
        "threads": { "7": [{
            "id": 1,
            "status": "active",
            "isDeleted": false,
            "threadContext": { "filePath": "/README.md", "rightFileStart": { "line": 1 } },
            "comments": [{
                "id": 1,
                "parentCommentId": 0,
                "commentType": "text",
                "content": "Is this the right wording?",
                "author": { "uniqueName": REVIEWER },
            }],
        }]},
        "policies": [
            ci_build("approved", json!({ "buildId": 101, "isExpired": false })),
            { "configuration": comments, "status": "rejected" },
        ],
        "branchPolicies": [comments],
    }))
    .await;
    // It runs no model: it serves its folder for the pull request step.
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    // Once the step polled the pull request a few times, a person resolves the thread, so the
    // policy approves it, and completes it.
    let polls = |state: &Value| state["policyLists"].as_u64().unwrap_or(0);
    let person = world.change_once(
        |state| state["prs"].as_array().is_some_and(|prs| !prs.is_empty()) && polls(state) >= 4,
        |state| {
            state["threads"]["7"][0]["status"] = json!("fixed");
            state["policies"][1]["status"] = json!("approved");
            state["prs"][0]["status"] = json!("completed");
            state["prs"][0]["closedBy"] = json!({ "uniqueName": REVIEWER });
        },
    );
    let ((states, said), ()) =
        tokio::join!(world.run(&boss, "reviewers=none update=off ci=off"), person);
    let StepState::Done { output, .. } = &states["ship"] else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(output.starts_with("Pull request #7 was merged"), "{output}");
    // The step named the open conversation, with its link, not as a rejected policy. (Once the
    // person resolves it between the step's two reads, the step may name the policy's
    // "comments to be resolved" for that one poll.)
    assert!(
        said.iter()
            .any(|text| text.contains("1 unresolved conversation")),
        "{said:#?}"
    );
    assert!(
        said.iter()
            .any(|text| text
                == "https://dev.azure.com/acme/app/_git/app/pullrequest/7?discussionId=1"),
        "{said:#?}"
    );
    assert!(
        !said
            .iter()
            .any(|text| text.contains("a rejected Azure DevOps branch policy")),
        "{said:#?}"
    );
    // Nothing completed it but the person.
    assert!(lines(&world.az.join("merges.jsonl")).is_empty());
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #4783: on Azure Repos, a step whose pull request only needs a required reviewer's
/// approval reports it to its boss, and whose: not while a comment is open too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_step_reports_when_only_a_required_reviewers_approval_is_missing() {
    let _az = FAKE_AZ.lock().await;
    let policy = |kind: &str, settings: Value| {
        json!({
            "configuration": { "isBlocking": true, "isEnabled": true, "isDeleted": false,
                "type": { "displayName": kind }, "settings": settings },
            "status": "rejected",
        })
    };
    let reviewers = json!({ "requiredReviewerIds": ["r-id"], "filenamePatterns": ["/src/*"] });
    let world = World::new(json!({
        "prs": [],
        "policies": [
            policy("Required reviewers", reviewers),
            policy("Comment requirements", json!({})),
        ],
        "iterations": { "7": [{ "id": 1, "author": { "uniqueName": USER } }] },
    }))
    .await;
    // It runs no model: it serves its folder for the pull request step.
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    let polls = |state: &Value| state["policyLists"].as_u64().unwrap_or(0);
    let mut settled = 0;
    let person = async {
        let opened = |state: &Value| state["prs"].as_array().is_some_and(|prs| !prs.is_empty());
        let reviewers = json!([{ "id": "r-id", "uniqueName": REVIEWER, "vote": 0,
            "isRequired": true }]);
        world
            .change_once(opened, |state| state["prs"][0]["reviewers"] = reviewers)
            .await;
        world
            .change_once(
                |state| polls(state) >= 4,
                |state| {
                    state["policies"][1]["status"] = json!("approved");
                    settled = polls(state);
                },
            )
            .await;
        world
            .change_once(
                |state| polls(state) >= settled + 4,
                |state| {
                    state["policies"][0]["status"] = json!("approved");
                    state["prs"][0]["status"] = json!("completed");
                    state["prs"][0]["closedBy"] = json!({ "uniqueName": REVIEWER });
                },
            )
            .await;
    };
    let ((states, said), ()) =
        tokio::join!(world.run(&boss, "reviewers=none update=off ci=off"), person);
    let StepState::Done { output, .. } = &states["ship"] else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(output.starts_with("Pull request #7 was merged"), "{output}");
    let alone = format!("only {REVIEWER} for /src/*");
    let first = said.iter().position(|text| *text == alone);
    let first = first.unwrap_or_else(|| panic!("{said:#?}"));
    let open = |text: &String| text.contains("comments to be resolved");
    assert!(said[..first].iter().any(open), "{said:#?}");
    assert!(!said[first - 1].contains("comments"), "{said:#?}");
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1878: the fake az runs its calls one at a time, as Azure DevOps applies each request
/// on its own, so the worker's `az repos pr policy list` can't undo the boss's merge. A list
/// that starts while the merge changes the state waits for that change and keeps it: the pull
/// request stays completed, and the list counts. Here the test is the merge midway: it holds the
/// fake's lock as a call does, read the state before the list started, and completes the pull
/// request once az recorded the list. Without the lock, the list wrote back the active pull
/// request it had read: in the review round above, the boss then waited for a completion Azure
/// DevOps never reported, left the merge to its owner, and the plan didn't finish.
#[tokio::test]
async fn the_fake_az_runs_calls_one_at_a_time_so_a_policy_list_keeps_a_merge_completed_meanwhile() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fake_az(dir);
    let state_path = dir.join("state.json");
    let read_state =
        || -> Value { serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap() };
    let active = json!({
        "pullRequestId": 7,
        "status": "active",
        "sourceRefName": format!("refs/heads/{BRANCH}"),
    });
    fs::write(
        &state_path,
        json!({ "user": USER, "prs": [active] }).to_string(),
    )
    .unwrap();
    // The boss's merge, midway: it holds the lock, and read the state before the list started.
    let lock = dir.join("state.lock");
    fs::File::create_new(&lock)
        .unwrap()
        .write_all(std::process::id().to_string().as_bytes())
        .unwrap();
    let mut merged = read_state();
    let list = tokio::process::Command::new("node")
        .arg(dir.join("fake-az.cjs"))
        .args(["repos", "pr", "policy", "list", "--id=7"])
        .args([
            "--organization=https://dev.azure.com/acme",
            "--output",
            "json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    timeout(wait(), async {
        while !fs::read_to_string(dir.join("calls.jsonl"))
            .unwrap_or_default()
            .contains("policy")
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("az didn't record the list");
    // The merge completes the pull request, and lets go of the lock.
    merged["prs"][0]["status"] = json!("completed");
    fs::write(&state_path, merged.to_string()).unwrap();
    fs::remove_file(&lock).unwrap();

    let listed = timeout(wait(), list.wait_with_output())
        .await
        .expect("the list didn't end")
        .unwrap();
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let state = read_state();
    assert_eq!(state["prs"][0]["status"], "completed", "{state}");
    assert_eq!(state["policyLists"], 1, "{state}");
    assert!(!lock.exists(), "the list kept the lock");
}

/// Issue #1396, part 3: on Azure Repos, a plan's pull request step follows the pull request's
/// build validation as its CI, and one that didn't run on the head is CI that didn't start, as
/// #1367 tells it on GitHub: the step says so, naming the build and why, and queues it again
/// (`az repos pr policy queue`, by its evaluation) without a commit. It then waits for the
/// build, and once it passes the boss completes the pull request at the same head, on CI.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_build_validation_that_didnt_start_is_reported_and_queued_again() {
    let _az = FAKE_AZ.lock().await;
    let mut world = World::new(json!({
        "prs": [],
        // The blocking build validation's last result expired: no build of it runs on the
        // head until it is queued again. It passes once listed 12 times.
        "policies": [{
            "evaluationId": "ci-evaluation",
            "configuration": {
                "isBlocking": true,
                "isEnabled": true,
                "isDeleted": false,
                "type": {
                    "id": "0609b952-1397-4640-95ec-e00a01b2c241",
                    "displayName": "Build",
                },
                "settings": { "displayName": "CI" },
            },
            "status": "approved",
            "context": { "buildId": 1, "isExpired": true },
        }],
        "policiesPassAfter": 12,
    }))
    .await;
    world.boss_profile.config.plan_merge = PlanMerge::Auto;
    world.boss_profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    // It runs no model: it serves its folder for the pull request step.
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    let (states, said) = world.run(&boss, "reviewers=none").await;
    let StepState::Done {
        output, verified, ..
    } = &states["ship"]
    else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(verified);
    assert!(
        output.starts_with(
            "Pull request #7 was merged: https://dev.azure.com/acme/app/_git/app/pullrequest/7"
        ) && !output.contains("This repository has no CI"),
        "{output}"
    );
    // The step said why CI didn't start, and that it queued the build again.
    let short = &world.signed[..7];
    assert!(
        said.iter().any(|text| text.contains(&format!(
            "CI didn't start on `{short}`: Azure Pipelines didn't run its build validation \
             `Build (CI)` (its last build's result expired)"
        ))),
        "{said:#?}"
    );
    assert!(
        said.iter().any(|text| text.contains(&format!(
            "queued the build validation `Build (CI)` again on `{short}` to start CI"
        ))),
        "{said:#?}"
    );
    // Queued once, by its evaluation, with no commit: the boss merged the signed work's head.
    let queued = lines(&world.az.join("queued.jsonl"));
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(queued[0]["evaluationId"], "ci-evaluation");
    assert_eq!(queued[0]["id"], "7");
    let merges = lines(&world.az.join("merges.jsonl"));
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_eq!(
        merges[0]["lastMergeSourceCommit"]["commitId"],
        world.signed.as_str()
    );
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1396, part 3: on Azure Repos, a build validation no build of was queued for the
/// wait for CI to start is queued again once, and what it queued gets that whole wait to start
/// too, as an empty commit's CI does on GitHub. Azure DevOps shows the queued evaluation without
/// a build for a while: the step doesn't queue it again meanwhile, and once its build passed,
/// the boss completes the pull request at the same head, on CI.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_queued_build_validation_gets_the_wait_for_ci_to_start_before_another_queue()
 {
    let _az = FAKE_AZ.lock().await;
    let mut world = World::new(json!({
        "prs": [],
        // No build of the blocking build validation was queued for the head. Queued again, it
        // reads queued without a build for two more listings, then has a build that passed.
        "policies": [{
            "evaluationId": "ci-evaluation",
            "configuration": {
                "isBlocking": true,
                "isEnabled": true,
                "isDeleted": false,
                "type": {
                    "id": "0609b952-1397-4640-95ec-e00a01b2c241",
                    "displayName": "Build",
                },
                "settings": { "displayName": "CI" },
            },
            "status": "queued",
            "context": {},
        }],
        "queuedBuildAfter": 2,
    }))
    .await;
    world.boss_profile.config.plan_merge = PlanMerge::Auto;
    world.boss_profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    let (states, said) = world.run(&boss, "reviewers=none").await;
    let StepState::Done {
        output, verified, ..
    } = &states["ship"]
    else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(verified);
    assert!(
        output.starts_with(
            "Pull request #7 was merged: https://dev.azure.com/acme/app/_git/app/pullrequest/7"
        ) && !output.contains("This repository has no CI"),
        "{output}"
    );
    let short = &world.signed[..7];
    assert!(
        said.iter().any(|text| text.contains(&format!(
            "CI didn't start on `{short}`: Azure Pipelines didn't run its build validation \
             `Build (CI)` (no build of it was queued in 3 seconds)"
        ))),
        "{said:#?}"
    );
    // Queued once: the step waited for the build it queued rather than queuing it again.
    let queued = lines(&world.az.join("queued.jsonl"));
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert!(
        !said.iter().any(|text| text.contains("it queued CI again")),
        "{said:#?}"
    );
    let merges = lines(&world.az.join("merges.jsonl"));
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_eq!(
        merges[0]["lastMergeSourceCommit"]["commitId"],
        world.signed.as_str()
    );
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1396, part 3: on Azure Repos, a plan's pull request step whose blocking build
/// validation failed starts a CI-fix round with the failed Azure Pipelines build's log, as it
/// does with a failed GitHub Actions job's: the logs of the build's failed tasks, read through
/// the pull requests' seam (the build's timeline and logs, `az devops invoke`). The round's
/// model is shown that log, under the build validation's name, and not the logs of the tasks
/// that passed or of the job around the failed task; its fix is pushed with the account, the
/// build validation passes on the new head, and the boss completes the pull request there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_failed_azure_pipelines_build_starts_a_ci_fix_round_with_its_log() {
    let _az = FAKE_AZ.lock().await;
    let record = |kind: &str, name: &str, result: &str, log: u64, start: &str| {
        json!({
            "type": kind,
            "name": name,
            "result": result,
            "state": "completed",
            "startTime": start,
            "log": { "id": log },
        })
    };
    let mut world = World::new(json!({
        "prs": [],
        // The blocking build validation failed: its build 41 failed in one task. Once the
        // step's branch moves, it builds the new head, and passes.
        "policies": [{
            "evaluationId": "ci-evaluation",
            "configuration": {
                "isBlocking": true,
                "isEnabled": true,
                "isDeleted": false,
                "type": {
                    "id": "0609b952-1397-4640-95ec-e00a01b2c241",
                    "displayName": "Build",
                },
                "settings": { "displayName": "CI" },
            },
            "status": "rejected",
            "context": { "buildId": 41 },
        }],
        "policiesPassOnPush": true,
        "pipelines": { "41": {
            "timeline": [
                record("Job", "Linux", "failed", 2, "2026-12-08T10:00:00Z"),
                record("Task", "Checkout", "succeeded", 3, "2026-12-08T10:00:01Z"),
                record("Task", "Check the README", "failed", 4, "2026-12-08T10:01:00Z"),
            ],
            "logs": {
                "2": ["the job's own log"],
                "3": ["Cloning the repository"],
                "4": [
                    "2026-12-08T10:01:30Z README.md doesn't describe the app",
                    "##[error]Bash exited with code '1'.",
                ],
            },
        }},
    }))
    .await;
    world.boss_profile.config.plan_merge = PlanMerge::Auto;
    world.boss_profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    let model = Arc::new(CiFixingModel::default());
    let worker = world.worker(|worker| worker.executor = Some(model.clone()));
    let (boss, worker) = world.start(worker).await;

    let (states, said) = world.run(&boss, "reviewers=none update=off").await;
    let StepState::Done {
        output, verified, ..
    } = &states["ship"]
    else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(verified);
    assert!(
        output.starts_with(
            "Pull request #7 was merged: https://dev.azure.com/acme/app/_git/app/pullrequest/7"
        ),
        "{output}"
    );

    // One CI-fix round, which read the failed build's log and showed it to the model.
    assert!(
        said.iter()
            .any(|text| text.contains("read the failed build's log for failed check `Build (CI)`")),
        "{said:#?}"
    );
    let shown = model.shown.lock().unwrap().clone();
    assert_eq!(shown.len(), 1, "{shown:#?}");
    let prompt = &shown[0];
    assert!(
        prompt.contains("source=\"Azure Pipelines failed build\"")
            && prompt.contains("Failed build: Build (CI)")
            && prompt.contains(
                "Check the README\t2026-12-08T10:01:30Z README.md doesn't describe the app"
            )
            && prompt.contains("Check the README\t##[error]Bash exited with code '1'.")
            && !prompt.contains("Cloning the repository")
            && !prompt.contains("the job's own log"),
        "{prompt}"
    );
    let read: Vec<(Value, Value)> = lines(&world.az.join("invoked.jsonl"))
        .into_iter()
        .filter(|call| call["area"] == "build")
        .map(|call| (call["resource"].clone(), call["route"]["logId"].clone()))
        .collect();
    assert_eq!(
        read,
        [
            (json!("timeline"), Value::Null),
            (json!("logs"), json!("4"))
        ]
    );

    // Its fix was pushed with the account, and the boss completed the pull request there.
    let head = bare_git(
        &world.origin,
        &["rev-parse", &format!("refs/heads/{BRANCH}")],
    );
    assert_ne!(head, world.signed);
    assert_eq!(
        bare_git(&world.origin, &["show", &format!("{head}:README.md")]),
        "valid work CI passes"
    );
    let merges = lines(&world.az.join("merges.jsonl"));
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_eq!(
        merges[0]["lastMergeSourceCommit"]["commitId"],
        head.as_str()
    );
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1891: a run tracked in the Azure Boards of the Azure DevOps project its repository is
/// in, whose account may read work items there but not write them, goes on untracked. Linking
/// the project as the profile's tracker, as Settings does, reads the process's backlog type
/// with the account of the repository connected in the project. Starting a run's tracking then
/// says plainly which permission the account lacks in which project, nothing is made in Azure
/// Boards, and the run goes on to its end, untracked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_work_items_permission_a_run_tracked_in_azure_boards_goes_on_untracked() {
    let _az = FAKE_AZ.lock().await;
    let world = World::new(json!({ "prs": [], "boards": { "access": "read" } })).await;
    // The boss's owner connected the repository: its account is the project's.
    world.connect(&world.boss_profile).await;
    let profile = &world.boss_profile;
    let mut linked = tracker::prepare_boards_link(profile, "ado:acme/app", None)
        .await
        .unwrap();
    assert_eq!(linked.info.work_item_type.as_deref(), Some("User Story"));
    linked.save(profile, tracker::Slot::Main, None).unwrap();

    let text = "say @worker:app Say hello";
    let plan = Plan::parse(text).unwrap();
    let refused = tracker::start(profile, &plan, "r0", "boss", &tracker::PlanInfo::default())
        .await
        .err()
        .expect("tracked without Work Items (Read & write)");
    let refused = format!("{refused:#}");
    assert!(
        refused.contains(
            "az login account worker@example.com can't create or change work items in Azure \
             DevOps project acme/app: it lacks the Work Items (Read & write) permission there"
        ),
        "{refused}"
    );

    let worker = world.worker(|worker| worker.executor = Some(Arc::new(DoingModel)));
    let (boss, worker) = world.start(worker).await;
    let ready = proofkin::plan::start(&boss, profile, text).unwrap();
    let run = timeout(wait(), ready.run(&boss, |_, _| {}))
        .await
        .expect("the run didn't finish");
    let said = matches!(
        &run.steps[0].state,
        StepState::Done { output, .. } if output.contains("Said hello.")
    );
    assert!(said, "{:?}", run.steps[0].state);
    assert!(run.tracked.is_none(), "{:?}", run.tracked);
    // az was asked for the run's work item each time, and refused it: nothing was made.
    let commands = world.commands();
    let asked = commands
        .iter()
        .filter(|command| *command == "boards work-item create")
        .count();
    assert_eq!(asked, 2, "{commands:?}");
    assert!(lines(&world.az.join("workitems.jsonl")).is_empty());
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1891: with the account of the repository its owner connected in the Azure DevOps
/// project, Plan › Draft's read of an existing work item (`ado:acme/app#1`) gets its title,
/// description, acceptance criteria and discussion as plain text, and a plan whose `track:`
/// names it starts its run's tracking on it, though no tracker is linked: the run reads the work
/// item, says there which run works on it, and puts a Task per step under it, with no work item
/// of its own and the work item's state as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_drafted_for_and_run_on_an_existing_work_item_reads_it_and_puts_its_tasks_under_it()
{
    let _az = FAKE_AZ.lock().await;
    let story = json!({
        "id": 1,
        "type": "User Story",
        "title": "Export orders as CSV",
        "description": "<div>Customers export their orders.</div>",
        "acceptanceCriteria": "<ul><li>A header row</li></ul>",
        "state": "New",
        "parent": null,
        "comments": [{ "text": "<div>Use UTF-8.</div>", "by": "Ada Lovelace" }],
    });
    let world = World::new(json!({ "prs": [], "boards": { "items": [story] } })).await;
    world.connect(&world.boss_profile).await;
    let profile = &world.boss_profile;

    let named = proofkin::plan_draft::Subject::parse("ado:acme/app#1")
        .unwrap()
        .unwrap();
    let ask = proofkin::plan_draft::Ask {
        issue: Some(named),
        ..Default::default()
    };
    let read = proofkin::plan_draft::read_issue(profile, &ask, None, &[], None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        read.read.text,
        "ado:acme/app#1 Export orders as CSV\n\n\
         Description:\nCustomers export their orders.\n\n\
         Acceptance criteria:\nA header row\n\n\
         Discussion, oldest first:\nAda Lovelace on 2026-12-01:\nUse UTF-8."
    );

    let before = world.commands().len();
    let plan = Plan::parse("track: ado:acme/app#1\nsay @worker:app Say hello").unwrap();
    let tracking = tracker::start(profile, &plan, "r1", "boss", &tracker::PlanInfo::default())
        .await
        .unwrap()
        .expect("the run is tracked on the work item");
    let issue = tracking.tracked.issue.clone().unwrap();
    assert_eq!(issue.number, 1);
    assert_eq!(tracking.tracked.steps["say"].number, 2);
    let items = world.state()["boards"]["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 2, "{items}");
    assert_eq!(items[1]["type"], "Task");
    assert_eq!(items[1]["parent"], 1);
    assert_eq!(items[0]["state"], "New");
    let said = items[0]["comments"][1].as_str().unwrap_or_default();
    assert!(
        said.contains("works on this work item, tracked by Proofkin"),
        "{items}"
    );
    // The run read work item 1, commented there, then made its Task and put it under work item
    // 1, each call with az's own sign-in.
    let ran = world.commands().split_off(before);
    let boards: Vec<&str> = ran
        .iter()
        .map(String::as_str)
        .filter(|command| command.starts_with("boards "))
        .collect();
    assert_eq!(
        boards,
        [
            "boards work-item show",
            "boards work-item update",
            "boards work-item create",
            "boards work-item relation add",
        ],
        "{ran:?}"
    );
}

/// Issue #1891: on Azure Repos, a plan's pull request step of a run tracked in the Azure Boards
/// of the repository's project links its pull request to its step's Task with the repository's
/// account (`az repos pr work-item add`) as it opens it, and again once a person removed the
/// link: the branch policy Check for linked work items then passes, and the boss merges the pull
/// request, rather than the step waiting for a person. It links no other work item.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_pull_request_step_links_its_task_so_the_linked_work_items_policy_passes()
{
    let _az = FAKE_AZ.lock().await;
    let blocking = |kind: Value, settings: Value| {
        json!({ "isBlocking": true, "isEnabled": true, "isDeleted": false, "type": kind,
            "settings": settings })
    };
    let mut world = World::new(json!({
        "prs": [],
        "boards": {},
        // A build validation that passed on the head, and Check for linked work items, which
        // rejects a pull request no work item is linked to.
        "policies": [
            {
                "configuration": blocking(json!({ "displayName": "Build" }),
                    json!({ "displayName": "CI" })),
                "status": "approved",
                "context": { "buildId": 101, "isExpired": false },
            },
            {
                "configuration": blocking(
                    json!({ "id": "40e92b44-2fe1-4dd6-b3d8-74a9c21d0c6e",
                        "displayName": "Work item linking" }),
                    json!({})),
                "status": "rejected",
            },
        ],
        // A person removes the link once.
        "unlinkOnce": true,
    }))
    .await;
    // The boss merges for its owner, whose account for the repository tracks the run too.
    world.boss_profile.config.plan_merge = PlanMerge::Auto;
    world.boss_profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    let text = "tracker: ado:acme/app\nmake @worker:app Signed work\n\
                ship after make pr @worker:app reviewers=none";
    let plan = Plan::parse(text).unwrap();
    let info = tracker::PlanInfo::default();
    let tracking = tracker::start(&world.boss_profile, &plan, "azure-repos", "boss", &info)
        .await
        .unwrap()
        .expect("the run is tracked in Azure Boards");
    let task = tracking.tracked.steps["ship"].number;
    let (states, said) = world
        .run_plan(&boss, text, tracking.refs.clone(), Some(&tracking))
        .await;
    let StepState::Done {
        output, verified, ..
    } = &states["ship"]
    else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(verified);
    assert!(
        output.starts_with(
            "Pull request #7 was merged: https://dev.azure.com/acme/app/_git/app/pullrequest/7"
        ),
        "{output}"
    );

    // Its pull request was linked to the step's Task as it opened, and again once a person
    // removed the link; no other work item was linked.
    let links: Vec<Value> = lines(&world.az.join("workitems.jsonl"))
        .into_iter()
        .filter(|line| {
            line.get("pullRequest").is_some() || line.get("unlinkedPullRequest").is_some()
        })
        .collect();
    assert_eq!(
        links,
        [
            json!({ "pullRequest": 7, "item": task }),
            json!({ "unlinkedPullRequest": 7, "items": [task] }),
            json!({ "pullRequest": 7, "item": task }),
        ]
    );
    let linked = format!("linked it to Azure Boards work item {task}");
    assert!(
        said.iter()
            .any(|text| text.contains(&format!("{linked} (https://"))),
        "{said:#?}"
    );
    assert!(
        said.iter()
            .any(|text| text.contains(&format!("{linked} again: the link was missing"))),
        "{said:#?}"
    );
    // The policy then passed: the boss completed the pull request, which Azure DevOps refuses
    // while a blocking policy hasn't passed, without bypassing one.
    let merges = lines(&world.az.join("merges.jsonl"));
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert!(merges[0]["bypassPolicy"].is_null(), "{}", merges[0]);
    let state = world.state();
    assert_eq!(state["prs"][0]["status"], "completed");
    assert_eq!(state["prs"][0]["workItemRefs"][0]["id"], task.to_string());
    let commands = world.commands();
    assert!(
        commands.iter().any(|c| c == "repos pr work-item add"),
        "{commands:?}"
    );

    let run =
        proofkin::runs::RunRecord::new("boss", &boss.id().to_string(), text, &plan, &states, 0);
    tracking.finish(&run).await;
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1891: when the repository's account may read work items but not change them, a pull
/// request step of a run tracked in Azure Boards can't link its pull request to its Task: its
/// card says plainly which permission the account lacks in which project, with Azure DevOps'
/// words, and the step goes on, so the boss merges a pull request no branch policy holds.
/// Nothing is linked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_work_items_write_a_pull_request_steps_card_says_why_its_task_isnt_linked() {
    let _az = FAKE_AZ.lock().await;
    let item = |id: u64, kind: &str| {
        json!({ "id": id, "type": kind, "title": format!("Item {id}"), "description": "",
            "state": "New", "parent": null, "comments": [] })
    };
    let mut world = World::new(json!({
        "prs": [],
        "boards": { "items": [item(1, "User Story"), item(2, "Task")], "access": "read" },
        // A build validation that passed on the head.
        "policies": [{
            "configuration": {
                "isBlocking": true, "isEnabled": true, "isDeleted": false,
                "type": { "displayName": "Build" }, "settings": { "displayName": "CI" },
            },
            "status": "approved",
            "context": { "buildId": 101, "isExpired": false },
        }],
    }))
    .await;
    world.boss_profile.config.plan_merge = PlanMerge::Auto;
    world.boss_profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    // The run's tracking made work item 1, and Task 2 for step ship, before the account lost
    // Work Items (Read & write).
    let issue = |id: u64| tracker::IssueRef {
        number: id,
        url: format!("https://dev.azure.com/acme/app/_workitems/edit/{id}"),
    };
    let tracked = tracker::TrackedRun {
        repo: Some("ado:acme/app".into()),
        issue: Some(issue(1)),
        steps: [("ship".to_owned(), issue(2))].into(),
        ..tracker::TrackedRun::default()
    };
    let text = "tracker: ado:acme/app\nmake @worker:app Signed work\n\
                ship after make pr @worker:app reviewers=none";
    let issues = tracker::IssueRefs::in_boards(&tracked);
    let (states, said) = world.run_plan(&boss, text, issues, None).await;
    let StepState::Done { output, .. } = &states["ship"] else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(output.starts_with("Pull request #7 was merged"), "{output}");
    let refused = "couldn't link it to Azure Boards work item 2: az login account \
                   worker@example.com can't create or change work items in Azure DevOps project \
                   acme/app: it lacks the Work Items (Read & write) permission there (Edit work \
                   items in this node";
    assert!(
        said.iter()
            .any(|text| text.contains("ready to merge") && text.contains(refused)),
        "{said:#?}"
    );
    let state = world.state();
    assert!(state["prs"][0]["workItemRefs"].is_null(), "{state}");
    assert!(lines(&world.az.join("workitems.jsonl")).is_empty());
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1891: a pull request step's card keeps saying what the step waits for as it links its
/// pull request to its Task. It says it linked it before it says the pull request is open and
/// waits for it to be merged. When a person removes the link from a pull request ready to merge,
/// and no branch policy notices, the step links it again at its next check of the link (every 10
/// minutes, here every 200 ms), and its card then says again that the pull request is ready to
/// merge: the boss merges only a pull request its card says is ready, and the owner's web UI shows
/// it so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pull_request_step_that_links_its_task_again_still_says_its_pull_request_is_ready() {
    let _az = FAKE_AZ.lock().await;
    let item = |id: u64, kind: &str| {
        json!({ "id": id, "type": kind, "title": format!("Item {id}"), "description": "",
            "state": "New", "parent": null, "comments": [] })
    };
    let world = World::new(json!({
        "prs": [],
        "boards": { "items": [item(1, "User Story"), item(2, "Task")] },
        // A build validation that passed on the head, and no policy that checks for linked work
        // items.
        "policies": [{
            "configuration": {
                "isBlocking": true, "isEnabled": true, "isDeleted": false,
                "type": { "displayName": "Build" }, "settings": { "displayName": "CI" },
            },
            "status": "approved",
            "context": { "buildId": 101, "isExpired": false },
        }],
    }))
    .await;
    let profile = world.worker_profile.clone();
    let worker = world.worker(|worker| {
        worker.serve_checks = true;
        worker.pulls = Some(Arc::new(FastPulls(
            ProfilePulls::new(profile),
            Some(Duration::from_millis(200)),
        )));
    });
    let (boss, worker) = world.start(worker).await;

    // The run's tracking made work item 1, and Task 2 for step ship. Its owner merges the pull
    // request: once the step said it is ready, a person removes its link, and once the step
    // linked it again, they complete it.
    let issue = |id: u64| tracker::IssueRef {
        number: id,
        url: format!("https://dev.azure.com/acme/app/_workitems/edit/{id}"),
    };
    let tracked = tracker::TrackedRun {
        repo: Some("ado:acme/app".into()),
        issue: Some(issue(1)),
        steps: [("ship".to_owned(), issue(2))].into(),
        ..tracker::TrackedRun::default()
    };
    let text = "tracker: ado:acme/app\nmake @worker:app Signed work\n\
                ship after make pr @worker:app reviewers=none";
    let issues = tracker::IssueRefs::in_boards(&tracked);
    let person = async {
        let said_ready = |state: &Value| {
            state["threads"]["7"].as_array().is_some_and(|threads| {
                threads.iter().any(|thread| {
                    thread["comments"][0]["content"]
                        .as_str()
                        .is_some_and(|text| text.starts_with("Ready to merge at"))
                })
            })
        };
        world
            .change_once(said_ready, |state| {
                state["prs"][0]["workItemRefs"] = json!([]);
            })
            .await;
        let linked = |state: &Value| {
            state["prs"][0]["workItemRefs"]
                .as_array()
                .is_some_and(|refs| !refs.is_empty())
        };
        world
            .change_once(linked, |state| {
                state["prs"][0]["status"] = json!("completed");
                state["prs"][0]["closedBy"] = json!({ "uniqueName": REVIEWER });
            })
            .await;
    };
    let ((states, said), ()) = tokio::join!(world.run_plan(&boss, text, issues, None), person);
    let StepState::Done { output, .. } = &states["ship"] else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(output.starts_with("Pull request #7 was merged"), "{output}");

    let at = |words: &str| {
        said.iter()
            .position(|text| text.contains(words))
            .unwrap_or_else(|| panic!("the step never said {words:?}: {said:#?}"))
    };
    // It linked the Task before it said what it waits for.
    let linked = at("linked it to Azure Boards work item 2 (");
    assert!(
        linked < at("is open: waiting for it to be merged"),
        "{said:#?}"
    );
    // Linked again, it said again that the pull request is ready for its owner to merge.
    let again = at("linked it to Azure Boards work item 2 again: the link was missing");
    assert!(at("ready for you to merge") < again, "{said:#?}");
    assert!(
        said[again + 1..]
            .iter()
            .any(|text| text.contains("ready for you to merge")),
        "{said:#?}"
    );
    let links: Vec<Value> = lines(&world.az.join("workitems.jsonl"))
        .into_iter()
        .filter(|line| line.get("pullRequest").is_some())
        .collect();
    assert_eq!(
        links,
        [
            json!({ "pullRequest": 7, "item": 2 }),
            json!({ "pullRequest": 7, "item": 2 }),
        ]
    );
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1891: each check of a pull request's link to its Task is an az call, so a pull request
/// step doesn't check it on each poll. It checks it as it opens the pull request, then only on a
/// poll whose policy evaluations show a blocking Check for linked work items that hasn't
/// approved the pull request, and otherwise every 10 minutes. Over many polls of a pull request
/// waiting for its owner to merge it, it lists the pull request's work items twice: as it opened
/// it, and once that policy rejected it after a person removed the link, which it links again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pull_request_step_checks_its_tasks_link_only_as_it_opens_it_and_while_a_policy_rejects_it()
 {
    let _az = FAKE_AZ.lock().await;
    let item = |id: u64, kind: &str| {
        json!({ "id": id, "type": kind, "title": format!("Item {id}"), "description": "",
            "state": "New", "parent": null, "comments": [] })
    };
    let blocking = |kind: Value, settings: Value| {
        json!({ "isBlocking": true, "isEnabled": true, "isDeleted": false, "type": kind,
            "settings": settings })
    };
    let world = World::new(json!({
        "prs": [],
        "boards": { "items": [item(1, "User Story"), item(2, "Task")] },
        // A build validation that passed on the head, and Check for linked work items, which
        // approves the pull request while a work item is linked to it.
        "policies": [
            {
                "configuration": blocking(json!({ "displayName": "Build" }),
                    json!({ "displayName": "CI" })),
                "status": "approved",
                "context": { "buildId": 101, "isExpired": false },
            },
            {
                "configuration": blocking(
                    json!({ "id": "40e92b44-2fe1-4dd6-b3d8-74a9c21d0c6e",
                        "displayName": "Work item linking" }),
                    json!({})),
                "status": "rejected",
            },
        ],
    }))
    .await;
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    // The run's tracking made work item 1, and Task 2 for step ship. Its owner merges the pull
    // request: once the step said it is ready and polled it 5 times more, a person removes its
    // link, and once the step linked it again and polled it 5 times more, they complete it.
    let issue = |id: u64| tracker::IssueRef {
        number: id,
        url: format!("https://dev.azure.com/acme/app/_workitems/edit/{id}"),
    };
    let tracked = tracker::TrackedRun {
        repo: Some("ado:acme/app".into()),
        issue: Some(issue(1)),
        steps: [("ship".to_owned(), issue(2))].into(),
        ..tracker::TrackedRun::default()
    };
    let text = "tracker: ado:acme/app\nmake @worker:app Signed work\n\
                ship after make pr @worker:app reviewers=none";
    let issues = tracker::IssueRefs::in_boards(&tracked);
    // The step's polls so far: each lists the pull request's policies.
    let polls = |state: &Value| state["policyLists"].as_u64().unwrap_or(0);
    let person = async {
        let said_ready = |state: &Value| {
            state["threads"]["7"].as_array().is_some_and(|threads| {
                threads.iter().any(|thread| {
                    thread["comments"][0]["content"]
                        .as_str()
                        .is_some_and(|text| text.starts_with("Ready to merge at"))
                })
            })
        };
        let linked = |state: &Value| {
            state["prs"][0]["workItemRefs"]
                .as_array()
                .is_some_and(|refs| !refs.is_empty())
        };
        let polled = std::cell::Cell::new(0);
        world
            .change_once(said_ready, |state| polled.set(polls(state)))
            .await;
        world
            .change_once(
                |state| polls(state) >= polled.get() + 5,
                |state| state["prs"][0]["workItemRefs"] = json!([]),
            )
            .await;
        world
            .change_once(linked, |state| polled.set(polls(state)))
            .await;
        world
            .change_once(
                |state| polls(state) >= polled.get() + 5,
                |state| {
                    state["prs"][0]["status"] = json!("completed");
                    state["prs"][0]["closedBy"] = json!({ "uniqueName": REVIEWER });
                },
            )
            .await;
    };
    let ((states, said), ()) = tokio::join!(world.run_plan(&boss, text, issues, None), person);
    let StepState::Done { output, .. } = &states["ship"] else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(output.starts_with("Pull request #7 was merged"), "{output}");
    assert!(
        said.iter().any(|text| {
            text.contains("linked it to Azure Boards work item 2 again: the link was missing")
        }),
        "{said:#?}"
    );

    // Over at least 10 polls, it listed the pull request's work items twice, and linked the Task
    // twice.
    let commands = world.commands();
    let count = |command: &str| commands.iter().filter(|c| *c == command).count();
    assert!(count("repos pr policy list") >= 10, "{commands:?}");
    assert_eq!(count("repos pr work-item list"), 2, "{commands:?}");
    assert_eq!(count("repos pr work-item add"), 2, "{commands:?}");
    boss.shutdown().await;
    worker.shutdown().await;
}

/// How a review round marks a reply as Proofkin's own.
const REPLY_MARKER: &str = "<!-- proofkin-review-reply -->";

/// The pull request's blocking build validation `Build (CI)`, its CI, as Azure DevOps evaluates
/// it: `status`, with `context` (its build, whether its result expired).
fn ci_build(status: &str, context: Value) -> Value {
    json!({
        "evaluationId": "ci-evaluation",
        "configuration": {
            "isBlocking": true,
            "isEnabled": true,
            "isDeleted": false,
            "type": {
                "id": "0609b952-1397-4640-95ec-e00a01b2c241",
                "displayName": "Build",
            },
            "settings": { "displayName": "CI" },
        },
        "status": status,
        "context": context,
    })
}

/// Issue #1894: when the folder's agent doesn't bring a queued pull request up to date, here as
/// it runs a release that doesn't know the boss's request, the boss does on Azure Repos as on
/// GitHub. Main moved since the pull request's build validation built it, so the boss, with the
/// account its owner connected the repository to, has Azure DevOps merge main into the branch,
/// with a merge commit, from the ready head only. The pull request keeps its place while its
/// build validation runs on the merge, as its card says, and the boss completes it at the
/// merge once that passed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_the_boss_merges_main_into_a_queued_pull_request_its_agent_cant_update() {
    let _az = FAKE_AZ.lock().await;
    let mut world = World::new(json!({
        "prs": [],
        // Its build validation passed on the pull request's merge with main, and builds each
        // new head of it, and passes.
        "policies": [ci_build("approved", json!({ "buildId": 1 }))],
        "policiesPassOnPush": true,
    }))
    .await;
    world.boss_profile.config.plan_merge = PlanMerge::Auto;
    world.boss_profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    world.open_pull_request();
    let main = world.advance_main();
    // Its agent serves its folder, and runs a release from before the boss's request.
    let worker = world.worker(|worker| {
        worker.serve_checks = true;
        worker.version = "0.50.0".into();
    });
    let (boss, worker) = world.start(worker).await;

    let (states, said) = world.run(&boss, "reviewers=none").await;
    let StepState::Done {
        output, verified, ..
    } = &states["ship"]
    else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(verified);
    assert!(
        output.starts_with(
            "Pull request #7 was merged: https://dev.azure.com/acme/app/_git/app/pullrequest/7"
        ),
        "{output}"
    );
    // Azure DevOps made the merge commit of the ready head and main's tip as the account, with
    // the message the step's agent gives one, and the boss moved the branch to it from the ready
    // head.
    let head = bare_git(
        &world.origin,
        &["rev-parse", &format!("refs/heads/{BRANCH}")],
    );
    assert_eq!(
        bare_git(
            &world.origin,
            &["show", "-s", "--format=%P%n%s%n%an", &head]
        ),
        format!("{} {main}\nMerge main into {BRANCH}\n{USER}", world.signed)
    );
    let updates = lines(&world.az.join("ref-updates.jsonl"));
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(updates[0]["oldObjectId"], world.signed.as_str());
    assert_eq!(updates[0]["newObjectId"], head.as_str());
    // It kept its place while CI ran on the merge, and said so.
    assert!(
        said.iter().any(|text| text.contains(
            "waiting for CI on the merge: the boss merged main in through Azure DevOps (its \
             agent runs v0.50.0); it keeps its place. Azure DevOps' passing branch policies \
             aren't enough: main moved since its CI ran"
        )),
        "{said:#?}"
    );
    // The boss completed the pull request at the merge, once its build validation passed there,
    // without bypassing a policy.
    let merges = lines(&world.az.join("merges.jsonl"));
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_eq!(
        merges[0]["lastMergeSourceCommit"]["commitId"],
        head.as_str()
    );
    assert!(merges[0]["bypassPolicy"].is_null(), "{}", merges[0]);
    // Every call went with az's own sign-in.
    world.commands();
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1894: the boss follows and merges a pull request whose folder's agent is gone on
/// Azure Repos as on GitHub, with the account its owner connected the repository to. Resumed
/// with no peer to take the pull request over, the boss waits while its blocking build
/// validation runs, its card saying so; once its branch policies pass, it completes it at the
/// signed head itself, without bypassing a policy, naming the Azure DevOps account in its
/// audit, and says so on the pull request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_the_boss_follows_and_merges_a_pull_request_whose_agent_is_gone() {
    let _az = FAKE_AZ.lock().await;
    let mut world = World::new(json!({
        "prs": [],
        // Its build validation runs until the boss's second look at it, as no peer follows it.
        "policies": [ci_build("running", json!({ "buildId": 1 }))],
        "policiesPassAfter": 2,
    }))
    .await;
    world.boss_profile.config.plan_merge = PlanMerge::Auto;
    world.boss_profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    world.open_pull_request();
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    // The run resumed with no peer to take the pull request over: the boss watches it.
    let mut ctx = RunContext::default();
    ctx.merge_checks.every = Duration::from_millis(50);
    let pull = json!({
        "request": {
            "pull": {
                "number": 7,
                "url": "https://dev.azure.com/acme/app/_git/app/pullrequest/7",
            },
            "signed": world.record,
            "from": "worker",
            "why": "worker was gone",
        },
        "repo": { "host": "dev.azure.com", "slug": "acme/app/app" },
        "on_boss": true,
    });
    ctx.resume
        .pulls
        .insert("ship".into(), serde_json::from_value(pull).unwrap());
    let text = [
        "track: off",
        "make @worker:app Signed work",
        "ship after make pr @worker:app reviewers=none",
    ]
    .join("\n");
    let (states, said) = world.run_plan_in(&boss, &text, ctx, None).await;
    let StepState::Done {
        output, verified, ..
    } = &states["ship"]
    else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(verified);
    assert_eq!(
        output,
        "Pull request #7 merged by the boss: worker was gone \
         (https://dev.azure.com/acme/app/_git/app/pullrequest/7)"
    );
    assert!(
        said.iter().any(|text| text.contains(
            "pull request #7: waiting for Azure DevOps' branch policies to pass: Build (CI)"
        )),
        "{said:#?}"
    );
    let state = world.state();
    assert!(state["policyLists"].as_u64() >= Some(2), "{state}");
    // It completed the pull request at the signed head, as the account.
    let merges = lines(&world.az.join("merges.jsonl"));
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_eq!(
        merges[0]["lastMergeSourceCommit"]["commitId"],
        world.signed.as_str()
    );
    assert!(merges[0]["bypassPolicy"].is_null(), "{}", merges[0]);
    assert_eq!(state["prs"][0]["closedBy"]["uniqueName"], USER);
    let audits = AuditLog::read(&world.boss_profile.audit_path(), 10).unwrap();
    assert!(
        audits.iter().any(|audit| audit.automatic_merge
            && audit.origin.as_deref().is_some_and(|text| text
                .contains("Azure DevOps account worker@example.com")
                && text.contains(&world.signed))),
        "{audits:?}"
    );
    let said_there = state["threads"]["7"].to_string();
    assert!(
        said_there.contains("The Proofkin boss merged this pull request"),
        "{said_there}"
    );
    world.commands();
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #5014: Azure DevOps gives a pull request's base only once its policies pass. While they
/// hold a new head, its card says that the merged skill size isn't known, not the last head's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_new_head_waiting_for_policies_drops_the_last_heads_skill_size() {
    let _az = FAKE_AZ.lock().await;
    let (_, said, _) = followed_with(&["CI".to_owned()], REPORT, async |world| {
        let skill = ".proofkin/skills/review.md";
        let file = world.clone.join(skill);
        let push = || {
            let to = format!("HEAD:refs/heads/{BRANCH}");
            git(&world.clone, &["push", "-q", "origin", &to]);
        };
        git(&world.clone, &["checkout", "-q", "--detach", &world.signed]);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "x".repeat(65_600)).unwrap();
        git(&world.clone, &["add", "-f", "--", skill]);
        git(&world.clone, &["commit", "-qm", "Add a skill"]);
        described(world, NO_RESULT, |state| {
            push();
            pass(state);
        })
        .await;
        looked(world).await;
        git(&world.clone, &["rm", "-q", "--", skill]);
        git(&world.clone, &["commit", "-qm", "Drop the skill"]);
        let hold = |state: &mut Value| {
            push();
            state["policies"][0]["status"] = json!("running");
        };
        world.change_once(|_| true, hold).await;
        looked(world).await;
        world.change_once(|_| true, pass).await;
        looked(world).await;
        world.change_once(|_| true, complete).await;
    })
    .await;
    let size = "review.md would be 65,600 bytes once merged into main";
    let unknown = said
        .iter()
        .position(|text| text.contains("once merged into main, isn't known: "))
        .unwrap_or_else(|| panic!("{said:#?}"));
    let (before, after) = said.split_at(unknown);
    assert!(before.iter().any(|text| text.contains(size)), "{said:#?}");
    assert!(!after.iter().any(|text| text.contains(size)), "{said:#?}");
}

/// Issue #5014: the boss, watching a pull request on Azure Repos alone, says a repository skill
/// its merge makes too large. Once the pull request is at another head, whose base Azure DevOps
/// fails to give, its card no longer says that size, but that the size isn't known.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_a_new_head_whose_base_cant_be_read_drops_the_last_heads_skill_size() {
    let _az = FAKE_AZ.lock().await;
    let mut world = World::new(json!({
        "prs": [],
        "policies": [ci_build("running", json!({ "buildId": 1 }))],
    }))
    .await;
    world.boss_profile.config.plan_merge = PlanMerge::Auto;
    world.boss_profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    // The boss's own clone, which has each commit.
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: world.repo.slug.clone(),
            host: world.repo.host.clone(),
            path: world.clone.clone(),
            branch: "main".into(),
        }],
    }
    .save(&world.boss_profile.repos_path())
    .unwrap();
    world.open_pull_request();
    let skill = ".proofkin/skills/review.md";
    let file = world.clone.join(skill);
    let push = || {
        let to = format!("HEAD:refs/heads/{BRANCH}");
        git(&world.clone, &["push", "-q", "origin", &to]);
    };
    git(&world.clone, &["checkout", "-q", "--detach", &world.signed]);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "x".repeat(65_600)).unwrap();
    git(&world.clone, &["add", "-f", "--", skill]);
    git(&world.clone, &["commit", "-qm", "Add a skill"]);
    push();
    git(&world.clone, &["rm", "-q", "--", skill]);
    git(&world.clone, &["commit", "-qm", "Drop the skill"]);

    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;
    let mut ctx = RunContext::default();
    ctx.merge_checks.every = Duration::from_millis(50);
    let pull = json!({
        "request": {
            "pull": {
                "number": 7,
                "url": "https://dev.azure.com/acme/app/_git/app/pullrequest/7",
            },
            "signed": world.record,
            "from": "worker",
            "why": "worker was gone",
        },
        "repo": { "host": "dev.azure.com", "slug": "acme/app/app" },
        "on_boss": true,
    });
    ctx.resume
        .pulls
        .insert("ship".into(), serde_json::from_value(pull).unwrap());
    let text = [
        "track: off",
        "make @worker:app Signed work",
        "ship after make pr @worker:app reviewers=none",
    ]
    .join("\n");
    // Each look lists the policies once, after it read the head and its base.
    let looked = |state: &Value, times: u64| state["policyLists"].as_u64() >= Some(times);
    let person = async {
        world
            .change_once(
                |state| looked(state, 3),
                |state| {
                    push();
                    state["failing"] = json!(["repos ref list"]);
                },
            )
            .await;
        world
            .change_once(
                |state| looked(state, 7),
                |state| {
                    state["failing"] = json!([]);
                    state["policies"][0]["status"] = json!("approved");
                },
            )
            .await;
    };
    let ((states, said), ()) = tokio::join!(world.run_plan_in(&boss, &text, ctx, None), person);
    assert!(
        matches!(states["ship"], StepState::Done { .. }),
        "{:?}\n{said:#?}",
        states["ship"]
    );
    let first = |words: &str| {
        said.iter()
            .position(|text| text.contains(words))
            .unwrap_or_else(|| panic!("no {words:?} in {said:#?}"))
    };
    let size = "review.md would be 65,600 bytes once merged into main";
    let unknown = first("once merged into its base, isn't known: ");
    assert!(said[unknown].contains("TF400898"), "{said:#?}");
    assert!(first(size) < unknown, "{said:#?}");
    let after = said.iter().skip(unknown);
    assert!(
        after.into_iter().all(|text| !text.contains(size)),
        "{said:#?}"
    );
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1894: the boss reviews the threads a round declined on Azure Repos as on GitHub, for
/// delegated sign-offs. The step's round declines a reviewer's two threads and waits for a
/// person; the boss, with the account its owner connected the repository to, shows its model the
/// declined threads and the pull request's diff, read through Azure DevOps (the files the head
/// changes, each one's text before and after). Its model upholds both: the boss replies in each
/// thread and resolves it, sets the round's failed `proofkin` status on the head to success, and
/// completes the pull request once its build validation passed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_the_boss_reviews_the_threads_a_round_declined_and_merges_once_upheld() {
    let _az = FAKE_AZ.lock().await;
    let reviewer_thread = |id: u64, text: &str| {
        json!({
            "id": id,
            "status": "active",
            "isDeleted": false,
            "threadContext": { "filePath": "/README.md", "rightFileStart": { "line": 1 } },
            "comments": [{
                "id": 1,
                "parentCommentId": 0,
                "commentType": "text",
                "content": text,
                "author": { "uniqueName": REVIEWER },
            }],
        })
    };
    let mut world = World::new(json!({
        "prs": [],
        // The reviewer's threads on the pull request the step opens (az numbers it 7).
        "threads": { "7": [
            reviewer_thread(1, "Say what the app does."),
            reviewer_thread(2, "Name the app."),
        ]},
        "policies": [ci_build("approved", json!({ "buildId": 1 }))],
    }))
    .await;
    let profile = &mut world.boss_profile;
    profile.config.plan_merge = PlanMerge::Auto;
    profile.config.delegate_signoffs = true;
    profile.config.copilot = Some(CopilotAuth::Token {
        host: "github.com".into(),
    });
    profile
        .config
        .models
        .entry(Provider::Copilot)
        .or_default()
        .default = Some("boss-reviewer".into());
    profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    let model = Arc::new(DecliningModel::default());
    let worker = world.worker(|worker| {
        worker.executor = Some(model.clone());
        worker
            .shares
            .set_review_from("app", &[REVIEWER.to_owned()])
            .unwrap();
    });
    let boss_model = Arc::new(UpholdingBoss::default());
    let (boss, worker) = world
        .start_with(worker, |boss| boss.executor = Some(boss_model.clone()))
        .await;

    let (states, said) = world.run(&boss, "reviewers=none update=off").await;
    let StepState::Done { output, .. } = &states["ship"] else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(
        output.starts_with(
            "Pull request #7 was merged: https://dev.azure.com/acme/app/_git/app/pullrequest/7"
        ),
        "{output}"
    );
    assert_eq!(model.rounds.load(Ordering::SeqCst), 1);
    assert!(
        said.iter()
            .any(|text| text.contains("the boss upheld 2 declined comments")),
        "{said:#?}"
    );

    // The boss's model was shown the declined threads and the diff Azure DevOps gave.
    let prompts = boss_model.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 1, "{prompts:#?}");
    let prompt = &prompts[0];
    let threads = prompt_threads(prompt, "Azure DevOps declined review threads").unwrap();
    let ids: Vec<&str> = threads.iter().filter_map(|t| t["id"].as_str()).collect();
    assert_eq!(ids, ["7:1", "7:2"]);
    let (_, diff) = prompt
        .split_once("<external_content source=\"Azure DevOps pull request diff\">")
        .expect("the boss's model wasn't shown the diff");
    assert!(
        diff.contains("diff --git a/README.md b/README.md")
            && diff.contains("-base\n+valid signed work"),
        "{prompt}"
    );
    assert!(
        prompt.contains("Do not edit files or use Azure DevOps.") && !prompt.contains("GitHub"),
        "{prompt}"
    );

    // It upheld both, replying as Proofkin in each thread and resolving it.
    let state = world.state();
    for thread in state["threads"]["7"].as_array().unwrap().iter().take(2) {
        assert_eq!(thread["status"], "fixed", "{thread}");
        let comments = thread["comments"].as_array().unwrap();
        let declined = comments[1]["content"].as_str().unwrap();
        assert!(
            declined.starts_with("Not changed: The README says what it must."),
            "{declined}"
        );
        let upheld = comments.last().unwrap();
        assert_eq!(upheld["author"]["uniqueName"], USER);
        assert_eq!(
            upheld["content"],
            format!("The boss agrees: The README is the app's own.\n\n{REPLY_MARKER}")
        );
    }
    // The round failed its status on the head for the declines; the boss set it to success.
    let statuses = state["statuses"][world.signed.as_str()].as_array().unwrap();
    let own: Vec<(&str, &str)> = statuses
        .iter()
        .filter(|status| status["context"]["name"] == "proofkin")
        .map(|status| {
            (
                status["state"].as_str().unwrap(),
                status["description"].as_str().unwrap(),
            )
        })
        .collect();
    let (failed, why) = own[own.len() - 2];
    assert_eq!(failed, "failed");
    assert!(
        why.starts_with("review comments need a person: declined review threads"),
        "{own:?}"
    );
    assert_eq!(
        own.last(),
        Some(&(
            "succeeded",
            "The boss reviewed and resolved the declined comments"
        ))
    );
    let audits = AuditLog::read(&world.boss_profile.audit_path(), 10).unwrap();
    assert!(
        audits.iter().any(
            |audit| audit.origin.as_deref().is_some_and(|text| text.starts_with(
                "Delegated review of declines on pull request #7 (step ship of run azure-repos)"
            ))
        ),
        "{audits:?}"
    );
    // The boss completed the pull request at the signed head, its threads resolved.
    let merges = lines(&world.az.join("merges.jsonl"));
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_eq!(
        merges[0]["lastMergeSourceCommit"]["commitId"],
        world.signed.as_str()
    );
    world.commands();
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Another plan's run, whose ready pull requests the tests put in the boss's merge queue.
const OTHER_RUN: &str = "other-run";

/// Main's required build validation `Build (CI)`, as `az repos policy list` lists it: it runs
/// pipeline 12.
fn main_ci() -> Value {
    json!({
        "isBlocking": true,
        "isEnabled": true,
        "isDeleted": false,
        "type": { "id": "0609b952-1397-4640-95ec-e00a01b2c241", "displayName": "Build" },
        "settings": { "displayName": "CI", "buildDefinitionId": 12 },
    })
}

impl World {
    /// Another plan's pull request `number` of the repository, from branch
    /// `p2p/other/<number>` into main: main with a file of its own, active, in the fake az's
    /// state. Its head.
    fn other_pull_request(&self, number: u64) -> String {
        let work = self.root.join(format!("other-{number}"));
        let path = |p: &Path| p.to_str().unwrap().to_owned();
        git(
            &self.root,
            &[
                "clone",
                "-q",
                "--branch",
                "main",
                &path(&self.origin),
                &path(&work),
            ],
        );
        git(&work, &["config", "core.autocrlf", "false"]);
        let file = format!("other-{number}.txt");
        fs::write(work.join(&file), format!("The work of #{number}\n")).unwrap();
        git(&work, &["add", "--", &file]);
        git(&work, &["commit", "-qm", &format!("The work of #{number}")]);
        let branch = format!("p2p/other/{number}");
        git(
            &work,
            &["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")],
        );
        let head = git(&work, &["rev-parse", "HEAD"]);
        let main = bare_git(&self.origin, &["rev-parse", "refs/heads/main"]);
        let mut state = self.state();
        state["prs"].as_array_mut().unwrap().push(json!({
            "pullRequestId": number,
            "status": "active",
            "isDraft": false,
            "title": format!("The work of #{number}"),
            "sourceRefName": format!("refs/heads/{branch}"),
            "targetRefName": "refs/heads/main",
            "lastMergeSourceCommit": { "commitId": head },
            "lastMergeTargetCommit": { "commitId": main },
            "mergeStatus": "succeeded",
            "repository": { "name": "app", "project": { "name": "app" } },
            "createdBy": { "uniqueName": USER },
            "closedBy": null,
        }));
        fs::write(self.az.join("state.json"), state.to_string()).unwrap();
        head
    }

    /// Puts pull request `number` of the repository, ready at `head` on its branch
    /// `p2p/other/<number>`, in the boss's merge queue, as step `step` of [`OTHER_RUN`] puts it
    /// there once ready: a batch may take it.
    fn queue_other(&self, number: u64, step: &str, head: &str) {
        let url = format!("https://dev.azure.com/acme/app/_git/app/pullrequest/{number}");
        let entry = merge_queue::Entry::new(
            "dev.azure.com",
            "acme/app/app",
            number,
            &url,
            OTHER_RUN,
            step,
        )
        .with_head(head, &format!("p2p/other/{number}"));
        merge_queue::join(&self.boss_profile.merge_queue_path(), entry).unwrap();
    }
}

/// Issue #1894: the boss builds merge-queue batches on Azure Repos as on GitHub (#1174), with
/// the account its owner connected the repository to. Three ready pull requests of acme/app/app
/// are tested together: Azure DevOps merges each into `proofkin/queue/1` from main, in queue
/// order, and the boss runs main's required build validation there, queuing its pipeline on the
/// batch branch's head, as Azure DevOps runs it on a pull request into main. Once that build
/// passed, the boss completes the three in that order at the heads it tested, without bringing
/// one up to date or bypassing a policy, so main ends with the batch's tree; then the batch
/// branch goes. Meanwhile the step's card says which batch its pull request is in, and the plan
/// records its merge as the boss's, naming the Azure DevOps account.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_the_boss_tests_ready_pull_requests_together_on_a_batch_branch_then_merges_them()
 {
    let _az = FAKE_AZ.lock().await;
    let mut world = World::new(json!({
        "prs": [],
        // Each pull request's build validation passed on its merge with main.
        "policies": [ci_build("approved", json!({ "buildId": 1 }))],
        "definitions": [{ "id": 12, "name": "app-ci", "yamlFilename": "azure-pipelines.yml" }],
        "branchPolicies": [main_ci()],
        // The build on the batch branch runs while the boss looks at it 5 times, then passes.
        "buildRunsFor": 5,
        "realMerges": true,
    }))
    .await;
    world.boss_profile.config.plan_merge = PlanMerge::Auto;
    world.boss_profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    let main = world.open_pull_request();
    let five = world.other_pull_request(5);
    let nine = world.other_pull_request(9);
    world.queue_other(5, "first", &five);
    world.queue_other(9, "second", &nine);
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    let ctx = RunContext {
        merge_checks: ChecksWait {
            every: Duration::from_millis(300),
            up_to: wait(),
        },
        ..RunContext::default()
    };
    let text = [
        "track: off",
        "make @worker:app Signed work",
        "ship after make pr @worker:app reviewers=none",
    ]
    .join("\n");
    let (states, said) = world.run_plan_in(&boss, &text, ctx, None).await;
    let StepState::Done {
        output, verified, ..
    } = &states["ship"]
    else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(verified);
    assert!(
        output.starts_with(
            "Pull request #7 was merged: https://dev.azure.com/acme/app/_git/app/pullrequest/7"
        ),
        "{output}"
    );
    assert!(
        said.iter().any(|text| text
            == "in batch 3 of 3 with #5 and #9 · CI on the batch, under a minute so far"),
        "{said:#?}"
    );
    // Azure DevOps merged each into the batch branch from main, in queue order, as the account.
    let branch = "proofkin/queue/1";
    let made = lines(&world.az.join("merge-commits.jsonl"));
    assert_eq!(made.len(), 3, "{made:#?}");
    let commit = |at: usize| made[at]["commit"].as_str().unwrap().to_owned();
    assert_eq!(made[0]["parents"], json!([main, five]));
    assert_eq!(made[1]["parents"], json!([commit(0), nine]));
    assert_eq!(made[2]["parents"], json!([commit(1), world.signed]));
    for (at, number) in [(0, 5), (1, 9), (2, 7)] {
        assert_eq!(
            made[at]["comment"],
            format!("Merge pull request {number} into {branch}")
        );
    }
    let tested = commit(2);
    assert_eq!(
        bare_git(&world.origin, &["show", "-s", "--format=%an", &tested]),
        USER
    );
    // The boss made the branch at the last merge, ran main's build validation's pipeline there
    // once, on that head, and deleted the branch once done.
    let name = format!("refs/heads/{branch}");
    let none = "0".repeat(40);
    let updates: Vec<Value> = lines(&world.az.join("ref-updates.jsonl"))
        .iter()
        .map(|u| {
            json!([
                u["name"],
                u["oldObjectId"],
                u["newObjectId"],
                u["updateStatus"]
            ])
        })
        .collect();
    assert_eq!(
        updates,
        [
            json!([name, none, tested, "succeeded"]),
            json!([name, tested, none, "succeeded"]),
        ]
    );
    let queued = lines(&world.az.join("queued-builds.jsonl"));
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(
        [
            &queued[0]["definition"],
            &queued[0]["branch"],
            &queued[0]["commit"]
        ],
        [&json!(12), &json!(name), &json!(tested)]
    );
    assert_eq!(
        bare_git(&world.origin, &["for-each-ref", "refs/heads/proofkin"]),
        ""
    );
    // It completed them in that order, each at the head the batch tested, so main has the
    // tested tree.
    let merges = lines(&world.az.join("merges.jsonl"));
    let merged: Vec<&str> = merges
        .iter()
        .map(|merge| merge["lastMergeSourceCommit"]["commitId"].as_str().unwrap())
        .collect();
    assert_eq!(
        merged,
        [five.as_str(), nine.as_str(), world.signed.as_str()]
    );
    assert!(
        merges.iter().all(|merge| merge["bypassPolicy"].is_null()),
        "{merges:?}"
    );
    let tree =
        |commit: &str| bare_git(&world.origin, &["rev-parse", &format!("{commit}^{{tree}}")]);
    assert_eq!(
        tree("refs/heads/main"),
        tree(&tested),
        "main has the tested tree"
    );
    assert!(merge_queue::read(&world.boss_profile.merge_queue_path()).is_empty());
    // The plan recorded the merge of its own pull request as the boss's, once, naming the Azure
    // DevOps account, and said so on the pull request.
    let audits = AuditLog::read(&world.boss_profile.audit_path(), 10).unwrap();
    let recorded: Vec<&str> = audits
        .iter()
        .filter(|audit| audit.automatic_merge)
        .filter_map(|audit| audit.origin.as_deref())
        .collect();
    assert!(
        recorded.len() == 1
            && recorded[0].contains("https://dev.azure.com/acme/app/_git/app/pullrequest/7")
            && recorded[0].contains("Azure DevOps account worker@example.com")
            && recorded[0].contains(&world.signed),
        "{recorded:?}"
    );
    let said_there = world.state()["threads"]["7"].to_string();
    assert!(
        said_there.contains("The Proofkin boss merged this pull request"),
        "{said_there}"
    );
    world.commands();
    boss.shutdown().await;
    worker.shutdown().await;
}

/// Issue #1894: on Azure Repos, CI runs on batch branches through the required build
/// validations of the repository's default branch, which the boss reads with the account its
/// owner connected the repository to. Main's build validation is optional here, so the boss
/// builds no batch: the merge queue records why and what to add, once, and the repository's
/// pull requests merge one at a time; the step's merges alone once the one before it left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_azure_repos_without_a_required_build_validation_the_merge_queue_goes_one_at_a_time() {
    let _az = FAKE_AZ.lock().await;
    let mut optional = main_ci();
    optional["isBlocking"] = json!(false);
    let mut world = World::new(json!({
        "prs": [],
        "policies": [ci_build("approved", json!({ "buildId": 1 }))],
        "definitions": [{ "id": 12, "name": "app-ci" }],
        "branchPolicies": [optional],
    }))
    .await;
    world.boss_profile.config.plan_merge = PlanMerge::Auto;
    world.boss_profile.save().unwrap();
    world.connect(&world.boss_profile).await;
    world.open_pull_request();
    let five = world.other_pull_request(5);
    world.queue_other(5, "first", &five);
    let worker = world.worker(|worker| worker.serve_checks = true);
    let (boss, worker) = world.start(worker).await;

    // Once the boss found whether CI runs on batch branches, #5 merges elsewhere and leaves.
    let path = world.boss_profile.merge_queue_path();
    let found = async {
        let found = timeout(wait(), async {
            loop {
                let queues = merge_queue::read_all(&path);
                if let merge_queue::Trigger::Missing(why) =
                    queues.trigger("dev.azure.com/acme/app/app")
                {
                    return why;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the boss didn't find whether CI runs on batch branches");
        merge_queue::leave(&path, OTHER_RUN, &["first"]).unwrap();
        found
    };
    let ((states, said), why) = tokio::join!(world.run(&boss, "reviewers=none"), found);
    assert_eq!(
        why,
        "CI doesn't run on batch branches: main has no required build validation policy, whose \
         pipeline the boss would run on them"
    );
    let StepState::Done { output, .. } = &states["ship"] else {
        panic!("{:?}\n{said:#?}", states["ship"]);
    };
    assert!(
        output.starts_with(
            "Pull request #7 was merged: https://dev.azure.com/acme/app/_git/app/pullrequest/7"
        ),
        "{output}"
    );
    // It merged alone, at the signed head: no batch was built, and no build queued.
    let merges = lines(&world.az.join("merges.jsonl"));
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_eq!(
        merges[0]["lastMergeSourceCommit"]["commitId"],
        world.signed.as_str()
    );
    assert!(lines(&world.az.join("merge-commits.jsonl")).is_empty());
    assert!(lines(&world.az.join("queued-builds.jsonl")).is_empty());
    // The boss read main's policies once for the queue, with the account's own sign-in, and
    // again as it completed the pull request, for the merge types they allow (#2496); the step
    // reads them at most once more, for its card.
    let commands = world.commands();
    let read = commands
        .iter()
        .filter(|command| *command == "repos policy list")
        .count();
    assert!((2..=3).contains(&read), "{read}: {commands:?}");
    boss.shutdown().await;
    worker.shutdown().await;
}
