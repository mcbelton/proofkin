//! Azure Repos behind the pull requests' seam (#1396, part 2): what [`crate::pulls`] does on
//! GitHub through gh, done on Azure DevOps through the Azure CLI (`az repos`, and
//! `az devops invoke` for what `az repos` has no command for), with the account the
//! repository's owner connected it to (see [`crate::repo_account`]).
//!
//! A linked repository is on Azure Repos when its host is (see [`RepoHost`]): its slug is then
//! `<organization>/<project>/<repository>`. Its folder's agent pushes the task branch with that
//! account's token, as git's HTTP header like on GitHub, opens the pull request
//! (`az repos pr create`), follows it (`az repos pr show`, its comment threads, its branch
//! policies' evaluations), marks a draft ready, answers and resolves review threads, and the
//! boss merges it at its ready head once its blocking branch policies pass (completing it
//! through the REST API, which refuses a head that moved).
//!
//! What Proofkin writes for az (titles, descriptions, comments) goes to az in files
//! (`--title=@<file>`, `--in-file`), never on its command line, where Windows' batch launcher
//! and az's own parsing would change it.
//!
//! A pull request step of a run tracked in Azure Boards links its pull request to the step's
//! Task, else the run's work item (`az repos pr work-item`, see [`AzureRepos::link_work_item`]),
//! when it opens it and again if the link goes missing: a branch policy that checks for linked
//! work items then passes (#1891).
//!
//! Azure Pipelines are the pull request's CI (part 3): its blocking build validations, as their
//! policy evaluations report them, are its checks. The step waits for them and names the one
//! that failed; its CI-fix round reads the logs of that build's failed tasks (its timeline and
//! logs, through `az devops invoke`), as it reads a failed GitHub Actions job's. A build
//! validation that didn't run on the head is reported and queued again
//! (`az repos pr policy queue`), as an empty commit starts GitHub Actions again (#1367). A pull
//! request no build validation applies to has no CI, and the folder's checks decide (#1153).
//! Connect a repository's CI stage names the pipelines that build it ([`pipelines`]).

use std::fmt::Write as _;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::Profile;
use crate::github::{
    CloneUpdate, GithubCredentials, LabeledChecks, MergeRefusal, PlanMergeCheck, Repo, TaskBase,
};
use crate::plan::NamedWorkItem;
use crate::protocol::ReadyPullRequest;
use crate::pulls::ci::{CheckLimits, LOG_TRIES};
use crate::pulls::reviews::{HostComment, HostThread};
use crate::pulls::{
    Asked, ChecksWait, CiLog, CommitStatus, Conflict, FailedCheck, MergeHost, MergedPullRequest,
    Opened, PullHead, PullRequestAsk, PullRequestCheck, ReviewThreads, Status,
};
use crate::repo_account::{AzureRepo, Cli, OsCredentialStore, RepoAccount, RepoAccounts};

/// The Azure DevOps REST API version of the calls through `az devops invoke`.
const API_VERSION: &str = "7.1";

/// The version of Azure DevOps' pull request labels API (a pull request's tags), still in
/// preview.
const LABELS_API_VERSION: &str = "7.1-preview.1";

/// The most of a pull request's description Azure DevOps keeps.
const MAX_DESCRIPTION: usize = 4000;

/// How long one az call may take.
const AZ_TIMEOUT: Duration = Duration::from_secs(120);

/// How long the boss waits for Azure DevOps to complete a merge it asked for.
const MERGE_WAIT: Duration = Duration::from_secs(60);

/// The merge state of an active pull request Azure DevOps could merge but whose blocking
/// branch policies haven't all passed yet (see [`Status::merge_wait`]).
pub(crate) const POLICIES_PENDING: &str = "AZURE_POLICIES_PENDING";

/// The merge state of an active pull request a blocking branch policy rejected.
pub(crate) const POLICY_REJECTED: &str = "AZURE_POLICY_REJECTED";

/// The type of Azure DevOps' build validation policy.
const BUILD_POLICY: &str = "0609b952-1397-4640-95ec-e00a01b2c241";

/// The type of Azure DevOps' work item linking policy (Check for linked work items).
const WORK_ITEM_LINKING_POLICY: &str = "40e92b44-2fe1-4dd6-b3d8-74a9c21d0c6e";

/// A blocking build validation that applies to a pull request, as its policy evaluation
/// reports it: one of the pull request's checks.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Build {
    /// Its name, as [`policy_name`] gives it.
    name: String,
    /// Its policy evaluation's ID, which queues it again.
    evaluation: Option<String>,
    /// Its latest Azure Pipelines build, whose log a CI round reads once it failed.
    build: Option<NonZeroU64>,
    state: BuildState,
    /// Its result as a merged pull request's evidence records it (see
    /// [`AzureRepos::merged_builds`]): `SUCCESS` or `FAILURE` once its build of the pull
    /// request's current merge passed or failed, even if that result expired since (completing
    /// the pull request updates its target branch); `IN_PROGRESS` while that build runs;
    /// `EXPECTED` without a build of it there.
    merged_result: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BuildState {
    Passed,
    Failed,
    /// Its build is queued for an agent or running.
    Running,
    /// No build of it runs for the head, and why. `now`: that is so at once (Azure DevOps
    /// couldn't queue it, its result expired, it is queued only by hand); otherwise only once
    /// it stays so for the wait for CI to start.
    NotStarted {
        why: &'static str,
        now: bool,
    },
}

/// A build validation that didn't run on a pull request's head (see
/// [`AzureRepos::ci_not_started`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalledBuild {
    /// Its name, as the step's card says it.
    pub name: String,
    /// Why it didn't run, in words.
    pub why: String,
    /// Its policy evaluation's ID, which queues it again.
    pub evaluation: Option<String>,
}

/// How a pull request's branch policies stand, as their evaluations report them
/// (`az repos pr policy list`). Only the blocking ones count, as when Azure DevOps completes
/// it: an optional policy's verdict holds nothing.
#[derive(Debug, PartialEq, Eq)]
enum Policies {
    /// Every blocking policy approved it, or doesn't apply to it.
    Passed,
    /// These blocking policies still evaluate it: a build queued, running or expired,
    /// reviewers who haven't approved yet.
    Pending(Vec<String>),
    /// These blocking policies rejected it: a failed build, a reviewer who rejected it.
    Rejected(Vec<String>),
}

/// A linked repository on Azure Repos, with the account its owner connected it to.
pub struct AzureRepos {
    repo: Repo,
    azure: AzureRepo,
    account: RepoAccount,
    token: String,
    cli: Cli,
}

impl AzureRepos {
    /// `profile`'s linked repository `repo`, with the account its owner (the profile, or a
    /// digital worker's owner) connected it to.
    pub async fn for_linked(profile: &Profile, repo: Repo) -> Result<Self> {
        let azure = AzureRepo::of_linked(&repo.host, &repo.slug)?;
        Self::with_account(profile, repo, azure).await
    }

    /// Repository `slug` on `host`, for the boss, which merges its pull requests without a
    /// clone, with the account `profile`'s owner connected it to.
    pub(crate) async fn for_boss(profile: &Profile, host: &str, slug: &str) -> Result<Self> {
        let azure = AzureRepo::of_linked(host, slug)?;
        let repo = Repo {
            name: azure.repository.clone(),
            slug: azure.slug(),
            host: host.to_owned(),
            path: PathBuf::new(),
            branch: String::new(),
        };
        Self::with_account(profile, repo, azure).await
    }

    async fn with_account(profile: &Profile, repo: Repo, azure: AzureRepo) -> Result<Self> {
        let owner = profile.account_profile()?;
        let store = OsCredentialStore::new(owner.clone());
        let cli = Cli::az();
        let (account, token) =
            crate::repo_account::kept_account(&owner.dir, &azure.repo_ref(), &store, &cli).await?;
        Ok(Self {
            repo,
            azure,
            account,
            token,
            cli,
        })
    }

    /// git's credentials for the clone: the account's token, sent to the host the clone's
    /// remote names (dev.azure.com, or the organization's visualstudio.com).
    async fn git(&self) -> GithubCredentials {
        let remote = origin_url(&self.repo.path).await;
        let host = remote
            .as_deref()
            .and_then(crate::repo_account::remote_host)
            .filter(|host| {
                crate::repo_account::RepoHost::of_host(host)
                    == crate::repo_account::RepoHost::AzureRepos
            })
            .unwrap_or_else(|| self.repo.host.clone());
        GithubCredentials {
            user: self.account.login(),
            host,
            token: self.token.clone(),
        }
    }

    fn organization(&self) -> String {
        format!("--organization={}", self.azure.organization_url())
    }

    fn project(&self) -> String {
        format!("--project={}", self.azure.project)
    }

    fn repository(&self) -> String {
        format!("--repository={}", self.azure.repository)
    }

    /// Runs az with `args` and the account; its JSON answer.
    async fn az(&self, args: &[&str]) -> Result<Value> {
        az_json(&self.cli, &self.account, &self.token, args).await
    }

    /// Calls Azure DevOps' Git REST API on `resource` (`az devops invoke`), at `route` (the
    /// project and repository are added), with `body` in a file.
    async fn invoke(
        &self,
        resource: &str,
        route: &[(&str, String)],
        method: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let mut route = route.to_vec();
        route.insert(0, ("repositoryId", self.azure.repository.clone()));
        self.devops_invoke("git", resource, &route, method, body)
            .await
    }

    /// Calls Azure DevOps' REST API `area` on `resource` (`az devops invoke`), at `route` (the
    /// project is added), with `body` in a file.
    async fn devops_invoke(
        &self,
        area: &str,
        resource: &str,
        route: &[(&str, String)],
        method: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        self.devops_invoke_at(API_VERSION, area, resource, route, method, body)
            .await
    }

    /// [`Self::devops_invoke`], at API version `version`.
    async fn devops_invoke_at(
        &self,
        version: &str,
        area: &str,
        resource: &str,
        route: &[(&str, String)],
        method: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let files = AzFiles::new()?;
        let mut args: Vec<String> = [
            "devops",
            "invoke",
            "--area",
            area,
            "--resource",
            resource,
            "--api-version",
            version,
            "--http-method",
            method,
            "--output",
            "json",
        ]
        .map(str::to_owned)
        .to_vec();
        args.push(self.organization());
        args.push("--route-parameters".to_owned());
        args.push(format!("project={}", self.azure.project));
        args.extend(route.iter().map(|(name, value)| format!("{name}={value}")));
        if let Some(body) = body {
            let path = files.write("body.json", &body.to_string())?;
            args.push("--in-file".to_owned());
            args.push(path.display().to_string());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.az(&args).await
    }

    /// Pull request `number` as Azure DevOps reports it.
    async fn show(&self, number: u64) -> Result<Value> {
        let id = format!("--id={number}");
        let pr = self
            .az(&[
                "repos",
                "pr",
                "show",
                &id,
                &self.organization(),
                "--output",
                "json",
            ])
            .await?;
        if pr["pullRequestId"].as_u64() != Some(number) {
            bail!(
                "Azure DevOps has no pull request {number} in {}",
                self.repo.slug
            );
        }
        if pr["repository"]["name"]
            .as_str()
            .is_some_and(|name| !name.eq_ignore_ascii_case(&self.azure.repository))
        {
            bail!(
                "pull request {number} isn't in {}: it is in another repository",
                self.repo.slug
            );
        }
        Ok(pr)
    }

    fn opened(&self, pr: &Value, existed: bool) -> Option<Opened> {
        let number = pr["pullRequestId"].as_u64()?;
        Some(Opened {
            number,
            url: self.azure.pull_request_url(number),
            state: state_of(pr)?.to_owned(),
            existed,
            proof: false,
        })
    }

    /// The newest pull request from `branch` whose head is `commit`: an earlier try of the
    /// step opened it.
    pub async fn find(&self, branch: &str, commit: &str) -> Result<Option<Opened>> {
        let source = format!("--source-branch={branch}");
        let list = self
            .az(&[
                "repos",
                "pr",
                "list",
                &self.organization(),
                &self.project(),
                &self.repository(),
                &source,
                "--status=all",
                "--output",
                "json",
            ])
            .await?;
        let prs = list
            .as_array()
            .context("Azure DevOps didn't list the pull requests")?;
        Ok(prs
            .iter()
            .filter(|pr| source_commit(pr) == Some(commit))
            .max_by_key(|pr| pr["pullRequestId"].as_u64())
            .and_then(|pr| self.opened(pr, true)))
    }

    /// Opens a pull request from `ask.branch` into the repository's branch, as
    /// [`crate::pulls::ProfilePulls`] does on GitHub: pushes the branch with the account, and
    /// adds the commit's proof to the description.
    pub async fn open(
        &self,
        profile: &Profile,
        ask: &PullRequestAsk,
        issues: &[String],
        asked: &Asked,
    ) -> Result<Opened> {
        if let Some(found) = self.find(&ask.branch, &ask.commit).await? {
            return Ok(found);
        }
        let mut refs = crate::github::task_branches(&self.repo)
            .await?
            .into_iter()
            .find(|b| b.name == ask.branch)
            .map(|b| b.issues)
            .unwrap_or_default();
        for issue in issues {
            if !refs.contains(issue) {
                refs.push(issue.clone());
            }
        }
        let mut body = crate::pulls::description(&refs, &self.repo.slug, asked, &ask.signoffs);
        let git = self.git().await;
        git.push(&self.repo, &ask.branch).await?;
        let proof = match git.pr_proof(&self.repo, &ask.branch, profile).await {
            Ok(Some(proof)) => {
                body += &proof.markdown;
                true
            }
            _ => false,
        };
        let files = AzFiles::new()?;
        let title = files.write("title.txt", &ask.title)?;
        let description = files.write("description.md", &fit_description(&body))?;
        let source = format!("--source-branch={}", ask.branch);
        let target = format!("--target-branch={}", self.repo.branch);
        let title = format!("--title=@{}", title.display());
        let description = format!("--description=@{}", description.display());
        let (organization, project, repository) =
            (self.organization(), self.project(), self.repository());
        let mut args = vec![
            "repos",
            "pr",
            "create",
            &organization,
            &project,
            &repository,
            &source,
            &target,
            &title,
            &description,
            "--output",
            "json",
        ];
        if ask.draft {
            args.push("--draft=true");
        }
        let pr = self.az(&args).await?;
        let mut opened = self
            .opened(&pr, false)
            .context("Azure DevOps didn't number the pull request it opened")?;
        opened.proof = proof;
        Ok(opened)
    }

    /// State and mergeability of pull request `number`. Its blocking build validations are its
    /// checks: CI started once each has a build on the head, and they pass once each passed.
    /// An active pull request Azure DevOps could merge waits while its blocking branch
    /// policies, build validations among them, haven't all passed.
    pub async fn status(&self, number: u64) -> Result<Status> {
        let status = status_of(&self.show(number).await?, number);
        if status.state != "OPEN" {
            return Ok(status);
        }
        let evaluations = self.evaluations(number).await?;
        let builds = builds_of(&evaluations)?;
        let mut status = with_builds(status, &builds);
        status.work_item_linking_unapproved = linking_unapproved(&evaluations);
        if status.merge_state.as_deref() != Some("CLEAN") {
            return Ok(status);
        }
        Ok(held_by(status, &policies_of(&evaluations)?, &builds))
    }

    /// The policy evaluations of pull request `number` (`az repos pr policy list`).
    async fn evaluations(&self, number: u64) -> Result<Value> {
        let id = format!("--id={number}");
        self.az(&[
            "repos",
            "pr",
            "policy",
            "list",
            &id,
            &self.organization(),
            "--output",
            "json",
        ])
        .await
    }

    /// A blocking build validation that failed on pull request `number`: the check a CI round
    /// is for, with its failed build, whose failed tasks' logs the round reads (see
    /// [`Self::build_log`]).
    pub async fn failed_build(&self, number: u64) -> Result<Option<FailedCheck>> {
        let builds = builds_of(&self.evaluations(number).await?)?;
        Ok(builds
            .into_iter()
            .find(|build| build.state == BuildState::Failed)
            .map(|build| FailedCheck::azure_build(build.name, build.build)))
    }

    /// The Azure Pipelines builds of merged pull request `number` as the checks of its merged
    /// head (#1894), as [`crate::pulls::ci::merged_checks`] reads a GitHub pull request's,
    /// passing or not. Azure DevOps must report it completed, from `branch` of this repository,
    /// at a full head commit. Each blocking build validation that applies to it is a required
    /// check, named as the step's card names it, with its policy evaluation's verdict (see
    /// [`Build::merged_result`]). Each build of the pull request's last merge is read
    /// (`az pipelines build show`): it must have built this pull request, from its merged head
    /// when Azure Pipelines names the head, and how long a finished one took is recorded.
    pub async fn merged_builds(&self, number: u64, branch: &str) -> Result<MergedPullRequest> {
        let pr = self.show(number).await?;
        anyhow::ensure!(
            state_of(&pr) == Some("MERGED")
                && branch_of(&pr["sourceRefName"]) == Some(branch)
                && pr["forkSource"].is_null(),
            "Azure DevOps didn't confirm a merged pull request for this step's branch"
        );
        let head = source_commit(&pr)
            .filter(|oid| {
                matches!(oid.len(), 40 | 64) && oid.bytes().all(|c| c.is_ascii_hexdigit())
            })
            .context("Azure DevOps didn't identify the merged head")?
            .to_owned();
        let mut checks = Vec::new();
        for build in builds_of(&self.evaluations(number).await?)? {
            let millis = match build.build.filter(|_| build.merged_result != "EXPECTED") {
                Some(id) => self.build_millis(number, &head, &build.name, id).await?,
                None => None,
            };
            checks.push(PullRequestCheck {
                name: crate::redact::redact(&build.name).0,
                required: true,
                result: build.merged_result.to_owned(),
                millis,
            });
        }
        Ok(MergedPullRequest {
            number,
            head,
            checks,
        })
    }

    /// How long Azure Pipelines build `id` of build validation `name` took, once it finished
    /// (`az pipelines build show`), after confirming that it built pull request `number`, from
    /// `head` when it names the head it built.
    async fn build_millis(
        &self,
        number: u64,
        head: &str,
        name: &str,
        id: NonZeroU64,
    ) -> Result<Option<u64>> {
        let id_arg = format!("--id={id}");
        let build = self
            .az(&[
                "pipelines",
                "build",
                "show",
                &id_arg,
                &self.organization(),
                &self.project(),
                "--output",
                "json",
            ])
            .await
            .with_context(|| format!("reading build {id} of `{name}`"))?;
        let merge = format!("refs/pull/{number}/merge");
        let built = build["triggerInfo"]["pr.sourceSha"].as_str();
        anyhow::ensure!(
            build["id"].as_u64() == Some(id.get())
                && build["sourceBranch"].as_str() == Some(merge.as_str())
                && built.is_none_or(|built| built.eq_ignore_ascii_case(head)),
            "Azure Pipelines didn't confirm that build {id} of `{name}` built the pull request's \
             merged head"
        );
        if build["status"].as_str() != Some("completed") {
            return Ok(None);
        }
        let at = |field: &str| chrono::DateTime::parse_from_rfc3339(build[field].as_str()?).ok();
        let took = at("finishTime").zip(at("startTime"));
        Ok(took.and_then(|(end, start)| u64::try_from((end - start).num_milliseconds()).ok()))
    }

    /// The log a CI-fix round reads of failed build validation `check`: the logs of its Azure
    /// Pipelines build's failed tasks, as the build's timeline lists them (through
    /// `az devops invoke`: az pipelines has no command for a build's logs), redacted, whole or
    /// as an excerpt of their first failures and their last lines, as a GitHub Actions job's
    /// log is (see [`CiLog::read`]). Like a GitHub Actions job's log, it is asked for again on
    /// an error or while the timeline names no failed task's log yet ([`LOG_TRIES`] times over
    /// 10 minutes).
    pub async fn build_log(&self, check: &FailedCheck) -> Result<CiLog> {
        let build = check.build.with_context(|| {
            format!(
                "Azure DevOps didn't say which build of `{}` failed",
                check.name
            )
        })?;
        let wait = crate::pulls::ci::log_retry_wait();
        let mut error = None;
        for attempt in 1..=LOG_TRIES {
            if attempt > 1 {
                tokio::time::sleep(wait).await;
            }
            match self.failed_tasks_log(build).await {
                Ok(Some(log)) => return Ok(CiLog::read(&log, "the failed build's log", attempt)),
                Ok(None) => error = None,
                Err(e) => error = Some(e),
            }
        }
        match error {
            Some(error) => Err(error.context(format!(
                "Azure Pipelines didn't provide build {build}'s log in {LOG_TRIES} tries over \
                 10 minutes"
            ))),
            None => bail!(
                "Azure Pipelines build {build} named no failed task with a log in {LOG_TRIES} \
                 tries over 10 minutes"
            ),
        }
    }

    /// The logs of the failed tasks of Azure Pipelines build `build` (without any, of its
    /// failed jobs), each line after its task's name, as `gh run view --log-failed` puts a
    /// step's; none while its timeline names no failed one with a log.
    async fn failed_tasks_log(&self, build: NonZeroU64) -> Result<Option<String>> {
        let build = build.to_string();
        let timeline = self
            .devops_invoke(
                "build",
                "timeline",
                &[("buildId", build.clone())],
                "GET",
                None,
            )
            .await?;
        let records = timeline["records"]
            .as_array()
            .context("Azure Pipelines didn't list the build's timeline")?;
        let failed = |kind: &str| {
            let mut found: Vec<(&Value, u64)> = records
                .iter()
                .filter(|record| {
                    record["type"].as_str() == Some(kind)
                        && record["result"].as_str() == Some("failed")
                })
                .filter_map(|record| Some((record, record["log"]["id"].as_u64()?)))
                .collect();
            found.sort_by_key(|(record, _)| {
                (
                    record["startTime"].as_str().unwrap_or_default().to_owned(),
                    record["order"].as_u64(),
                )
            });
            found
        };
        let mut tasks = failed("Task");
        if tasks.is_empty() {
            tasks = failed("Job");
        }
        let mut log = String::new();
        for (task, id) in tasks {
            let lines = self
                .devops_invoke(
                    "build",
                    "logs",
                    &[("buildId", build.clone()), ("logId", id.to_string())],
                    "GET",
                    None,
                )
                .await?;
            let lines = lines["value"]
                .as_array()
                .context("Azure Pipelines didn't give a failed task's log lines")?;
            let name = task["name"]
                .as_str()
                .unwrap_or("a failed task")
                .replace(char::is_control, " ");
            for line in lines.iter().filter_map(Value::as_str) {
                writeln!(log, "{name}\t{line}").expect("writing to a String");
            }
        }
        Ok((!log.trim().is_empty()).then_some(log))
    }

    /// Whether CI didn't start on `head` of pull request `number`, a head whose build
    /// validations the step first saw not running `waited` ago: Azure DevOps couldn't queue
    /// one, its result expired, or it is queued only by hand; or, after `wait`, none of its
    /// builds was queued for the head.
    pub async fn ci_not_started(
        &self,
        number: u64,
        head: &str,
        waited: Duration,
        wait: Duration,
    ) -> Result<Option<crate::github::CiNotStarted>> {
        let builds = builds_of(&self.evaluations(number).await?)?;
        let stalled = stalled_builds(&builds, waited, wait);
        Ok((!stalled.is_empty()).then(|| crate::github::CiNotStarted {
            head: head.to_owned(),
            why: crate::github::NotStartedWhy::BuildValidation { builds: stalled },
        }))
    }

    /// Queues the build validations of pull request `number` that didn't run (`found`) again
    /// (`az repos pr policy queue`): what it queued, in words.
    pub async fn queue_builds(
        &self,
        number: u64,
        found: &crate::github::CiNotStarted,
    ) -> Result<String> {
        let crate::github::NotStartedWhy::BuildValidation { builds } = &found.why else {
            bail!("Azure DevOps queues only build validations again");
        };
        let id = format!("--id={number}");
        let mut queued = Vec::new();
        for build in builds {
            let evaluation = build.evaluation.as_deref().with_context(|| {
                format!(
                    "Azure DevOps didn't say which evaluation of `{}` to queue again",
                    build.name
                )
            })?;
            let evaluation = format!("--evaluation-id={evaluation}");
            self.az(&[
                "repos",
                "pr",
                "policy",
                "queue",
                &id,
                &evaluation,
                &self.organization(),
                "--output",
                "json",
            ])
            .await
            .with_context(|| format!("queuing `{}` again", build.name))?;
            queued.push(format!("`{}`", build.name));
        }
        Ok(format!(
            "queued the build validation {} again",
            queued.join(", ")
        ))
    }

    pub async fn mark_ready(&self, number: u64) -> Result<()> {
        let id = format!("--id={number}");
        let pr = self
            .az(&[
                "repos",
                "pr",
                "update",
                &id,
                &self.organization(),
                "--draft=false",
                "--output",
                "json",
            ])
            .await?;
        if pr["isDraft"].as_bool() != Some(false) {
            bail!("Azure DevOps didn't confirm that it marked the draft ready for review");
        }
        Ok(())
    }

    /// Adds `login` (an Azure DevOps user, as az names them: by email, see [`user_ok`]) to pull
    /// request `number`'s reviewers, an optional one (`az repos pr reviewer add`), then, when
    /// `required`, makes them a required one through the REST API: az adds only optional
    /// reviewers. Once az added them, they review it: why they couldn't be made required (none:
    /// they are, or weren't to be) is the answer, not an error.
    pub async fn request_reviewer(
        &self,
        number: u64,
        login: &str,
        required: bool,
    ) -> Result<Option<String>> {
        let id = format!("--id={number}");
        let reviewer = format!("--reviewers={login}");
        let reviewers = self
            .az(&[
                "repos",
                "pr",
                "reviewer",
                "add",
                &id,
                &reviewer,
                &self.organization(),
                "--output",
                "json",
            ])
            .await?;
        if !required {
            return Ok(None);
        }
        Ok(self
            .make_required(number, login, &reviewers)
            .await
            .err()
            .map(|e| format!("{e:#}")))
    }

    /// Makes `login`, one of pull request `number`'s `reviewers` as az listed them, a required
    /// reviewer. az names a reviewer by their `uniqueName`, which for most users is their email,
    /// but not for every guest.
    async fn make_required(&self, number: u64, login: &str, reviewers: &Value) -> Result<()> {
        let added = reviewers
            .as_array()
            .and_then(|all| {
                all.iter().find(|r| {
                    r["uniqueName"]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(login))
                })
            })
            .with_context(|| {
                format!("Azure DevOps didn't list {login} among the pull request's reviewers")
            })?;
        let reviewer_id = added["id"]
            .as_str()
            .with_context(|| format!("Azure DevOps gave {login} no ID"))?;
        let made = self
            .invoke(
                "pullRequestReviewers",
                &[
                    ("pullRequestId", number.to_string()),
                    ("reviewerId", reviewer_id.to_owned()),
                ],
                "PUT",
                Some(&json!({ "id": reviewer_id, "isRequired": true })),
            )
            .await?;
        if made["isRequired"].as_bool() != Some(true) {
            bail!("Azure DevOps didn't confirm that {login} is a required reviewer");
        }
        Ok(())
    }

    /// Tags pull request `number` with `labels` (Azure DevOps' pull request tags), one at a
    /// time: Azure DevOps answers each with the tag it added. One that fails stops the rest,
    /// and its error names those that went on before it.
    pub async fn add_labels(&self, number: u64, labels: &[String]) -> Result<()> {
        let route = [
            ("repositoryId", self.azure.repository.clone()),
            ("pullRequestId", number.to_string()),
        ];
        let mut added: Vec<&str> = Vec::new();
        for label in labels {
            let tagged = self
                .devops_invoke_at(
                    LABELS_API_VERSION,
                    "git",
                    "pullRequestLabels",
                    &route,
                    "POST",
                    Some(&json!({ "name": label })),
                )
                .await
                .and_then(|tag| {
                    if tag["name"]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(label))
                    {
                        Ok(())
                    } else {
                        bail!("Azure DevOps didn't confirm that it added the tag {label}")
                    }
                });
            if let Err(e) = tagged {
                if added.is_empty() {
                    return Err(e);
                }
                return Err(e.context(format!(
                    "tagged it with {} only, not with {label}",
                    added.join(", ")
                )));
            }
            added.push(label);
        }
        Ok(())
    }

    /// Links pull request `number` to Azure Boards work item `item` of a run tracked there
    /// (#1891) with the account, unless it is linked already: whether it linked it now (see
    /// [`crate::tracker::link_pull_request`]). Then a branch policy that checks for linked work
    /// items passes.
    pub async fn link_work_item(&self, number: u64, item: &NamedWorkItem) -> Result<bool> {
        crate::tracker::link_pull_request(
            &self.azure,
            &self.account,
            &self.token,
            Cli::az(),
            number,
            item,
        )
        .await
    }

    /// Comments on pull request `number`, in a thread of its own that is closed at once: it
    /// says something, and leaves nothing for anyone to resolve.
    pub async fn comment(&self, number: u64, body: &str) -> Result<()> {
        let body = json!({
            "comments": [{ "parentCommentId": 0, "content": body, "commentType": "text" }],
            "status": "closed",
        });
        self.invoke(
            "pullRequestThreads",
            &[("pullRequestId", number.to_string())],
            "POST",
            Some(&body),
        )
        .await
        .map(drop)
    }

    /// The open review threads of pull request `number`, and with `history` the comments
    /// this account wrote on it (see [`ReviewThreads::from_host`]).
    pub async fn review_threads(&self, number: u64, history: bool) -> Result<ReviewThreads> {
        let reply = self
            .invoke(
                "pullRequestThreads",
                &[("pullRequestId", number.to_string())],
                "GET",
                None,
            )
            .await?;
        let threads = reply["value"]
            .as_array()
            .context("Azure DevOps didn't list the pull request's threads")?;
        let (mut open, mut written) = (Vec::new(), Vec::new());
        for thread in threads {
            if thread["isDeleted"].as_bool() == Some(true) {
                continue;
            }
            let Some(id) = thread["id"].as_u64() else {
                continue;
            };
            let comments: Vec<HostComment> = thread["comments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| {
                    c["isDeleted"].as_bool() != Some(true)
                        && c["commentType"].as_str().is_none_or(|kind| kind == "text")
                })
                .map(|c| HostComment {
                    id: format!("{id}/{}", c["id"].as_u64().unwrap_or_default()),
                    author: c["author"]["uniqueName"].as_str().map(str::to_owned),
                    body: c["content"].as_str().unwrap_or_default().to_owned(),
                })
                .collect();
            // A thread of the host's own (a vote, a push) has no comment of a person's.
            if comments.is_empty() {
                continue;
            }
            let active = matches!(thread["status"].as_str(), Some("active" | "pending"));
            if !active {
                written.extend(comments);
                continue;
            }
            let context = &thread["threadContext"];
            let path = context["filePath"]
                .as_str()
                .map(|path| path.trim_start_matches('/').to_owned())
                .unwrap_or_default();
            let line = context["rightFileStart"]["line"]
                .as_u64()
                .or(context["leftFileStart"]["line"].as_u64());
            if history {
                written.extend(comments.iter().map(|c| HostComment {
                    id: c.id.clone(),
                    author: c.author.clone(),
                    body: c.body.clone(),
                }));
            }
            // Replying to and resolving a thread need its pull request, which the step's
            // calls name only through the thread.
            open.push(HostThread {
                id: format!("{number}:{id}"),
                path,
                line,
                comments,
            });
        }
        let viewer = self.account.login();
        Ok(ReviewThreads::from_host(
            &viewer,
            open,
            history.then_some(written.as_slice()),
        ))
    }

    /// Whether pull request `number` has an open thread a person wrote.
    async fn has_open_thread(&self, number: u64) -> Result<bool> {
        Ok(self.review_threads(number, false).await?.unresolved > 0)
    }

    /// Replies to review thread `thread` (`<number>:<thread>`, see [`Self::review_threads`]).
    pub async fn reply_to_review(&self, thread: &str, body: &str) -> Result<()> {
        let body = json!({
            "parentCommentId": 1,
            "content": crate::pulls::reviews::reply_body(body),
            "commentType": "text",
        });
        self.invoke(
            "pullRequestThreadComments",
            &thread_route(thread)?,
            "POST",
            Some(&body),
        )
        .await
        .map(drop)
    }

    /// Resolves review thread `thread` (`<number>:<thread>`).
    pub async fn resolve_review(&self, thread: &str) -> Result<()> {
        let reply = self
            .invoke(
                "pullRequestThreads",
                &thread_route(thread)?,
                "PATCH",
                Some(&json!({ "status": "fixed" })),
            )
            .await?;
        if reply["status"].as_str() != Some("fixed") {
            bail!("Azure DevOps didn't confirm that it resolved the review thread");
        }
        Ok(())
    }

    /// Reports maintenance on `commit`, as Proofkin's own `proofkin` status.
    pub async fn set_commit_status(
        &self,
        commit: &str,
        state: CommitStatus,
        description: &str,
    ) -> Result<()> {
        let description: String = crate::redact::redact(description)
            .0
            .replace(char::is_control, " ")
            .chars()
            .take(140)
            .collect();
        let state = match state {
            CommitStatus::Pending => "pending",
            CommitStatus::Success => "succeeded",
            CommitStatus::Failure => "failed",
        };
        let body = json!({
            "state": state,
            "description": description,
            "context": { "name": "proofkin", "genre": "proofkin" },
        });
        self.invoke(
            "statuses",
            &[("commitId", commit.to_owned())],
            "POST",
            Some(&body),
        )
        .await
        .map(drop)
    }

    /// The linked clone, and git's credentials for it.
    pub async fn merge_repository(&self) -> (Repo, GithubCredentials) {
        (self.repo.clone(), self.git().await)
    }

    pub async fn update(&self, max_age: Duration) -> Result<CloneUpdate> {
        self.git().await.update_clone(&self.repo, max_age).await
    }

    pub async fn task_base(&self, base: &str) -> Result<TaskBase> {
        self.git().await.task_base(&self.repo, base).await
    }

    /// The commit branch `branch` of the repository is at now.
    async fn branch_head(&self, branch: &str) -> Result<String> {
        let filter = format!("--filter=heads/{branch}");
        let refs = self
            .az(&[
                "repos",
                "ref",
                "list",
                &self.organization(),
                &self.project(),
                &self.repository(),
                &filter,
                "--output",
                "json",
            ])
            .await?;
        let name = format!("refs/heads/{branch}");
        refs.as_array()
            .into_iter()
            .flatten()
            .find(|r| r["name"].as_str() == Some(name.as_str()))
            .and_then(|r| r["objectId"].as_str())
            .map(str::to_owned)
            .with_context(|| format!("Azure DevOps has no branch {branch} in {}", self.repo.slug))
    }

    fn number(id: &str) -> Result<u64> {
        id.parse()
            .with_context(|| format!("{id:?} isn't an Azure DevOps pull request's number"))
    }
}

#[async_trait]
impl MergeHost for AzureRepos {
    fn host_name(&self) -> &'static str {
        "Azure DevOps"
    }

    fn account_words(&self) -> String {
        format!("Azure DevOps account {}", self.account.login())
    }

    fn confirm_account(&self, profile: &Profile) -> Result<()> {
        let owner = profile.account_profile()?;
        let kept = RepoAccounts::load(&owner.dir)?;
        if kept.get(&self.azure.repo_ref()) != Some(&self.account) {
            bail!("the boss's Azure DevOps account changed while it was checking the pull request");
        }
        Ok(())
    }

    /// Waits while Azure DevOps works out whether the ready pull request can be merged, and
    /// while a blocking branch policy (required reviewers, build validation) still evaluates
    /// it: it is ready only once they all pass, and never once one rejected it. It merges on
    /// CI once each blocking build validation passed on the head; a pull request none applies
    /// to, only on the checks its folder's agent ran without CI (#1153). Strict, it is behind
    /// when its base branch moved on from the commit its builds merged it with, or from the
    /// one those checks ran on. A build still in progress is waited for: re-running a check
    /// stuck in progress past its limit (#1623) is GitHub Actions', so `_stuck` isn't read, nor
    /// is `_labeled`: an Azure Repos pull request's tags start no GitHub Actions workflow (#1646).
    async fn check_ready(
        &self,
        _host: &str,
        _slug: &str,
        branch: &str,
        ready: &ReadyPullRequest,
        wait: ChecksWait,
        strict: bool,
        _stuck: Option<&CheckLimits>,
        _labeled: &LabeledChecks,
    ) -> Result<PlanMergeCheck> {
        let url = self.azure.pull_request_url(ready.number);
        if ready.number == 0 || !ready.url.eq_ignore_ascii_case(&url) {
            bail!("the ready pull request isn't in the folder's linked repository");
        }
        if !matches!(ready.head.len(), 40 | 64)
            || !ready.head.bytes().all(|b| b.is_ascii_hexdigit())
        {
            bail!("the folder's agent didn't report a full head commit ID");
        }
        let checked_base = ready
            .without_ci
            .as_deref()
            .and_then(|record| record.git.as_ref())
            .map(|git| git.base.clone());
        let deadline = tokio::time::Instant::now() + wait.up_to;
        loop {
            let mut pending = None;
            let pr = self.show(ready.number).await?;
            if state_of(&pr) != Some("OPEN") {
                bail!("Azure DevOps didn't report the pull request as active");
            }
            if source_commit(&pr) != Some(ready.head.as_str()) {
                bail!("the pull request's head changed on Azure DevOps");
            }
            if branch_of(&pr["sourceRefName"]) != Some(branch) || !pr["forkSource"].is_null() {
                bail!("the pull request isn't for this step's branch");
            }
            if pr["isDraft"].as_bool() != Some(false) {
                bail!("Azure DevOps reports the pull request as a draft");
            }
            match pr["mergeStatus"].as_str() {
                Some("succeeded") => {
                    if self.has_open_thread(ready.number).await? {
                        bail!("an open review thread needs to be resolved");
                    }
                    let evaluations = self.evaluations(ready.number).await?;
                    let builds = builds_of(&evaluations)?;
                    match policies_of(&evaluations)? {
                        Policies::Rejected(names) => bail!(
                            "Azure DevOps' branch policies rejected the pull request: {}",
                            names.join(", ")
                        ),
                        Policies::Pending(names) => pending = Some(names),
                        // A build of an earlier merge passes its policy, but not as CI here.
                        Policies::Passed
                            if builds.iter().any(|build| build.state != BuildState::Passed) =>
                        {
                            pending = Some(
                                builds
                                    .iter()
                                    .filter(|build| build.state != BuildState::Passed)
                                    .map(|build| build.name.clone())
                                    .collect(),
                            );
                        }
                        Policies::Passed => {
                            let with_ci = !builds.is_empty();
                            let tested = if with_ci {
                                pr["lastMergeTargetCommit"]["commitId"]
                                    .as_str()
                                    .map(str::to_owned)
                            } else {
                                Some(checked_base.clone().context(
                                    "no Azure Pipelines build validation applies to the pull \
                                     request, and its folder's agent sent no record of the \
                                     checks it ran without CI",
                                )?)
                            };
                            if strict {
                                let base = branch_of(&pr["targetRefName"]).context(
                                    "Azure DevOps didn't report the pull request's base branch",
                                )?;
                                if Some(self.branch_head(base).await?) != tested {
                                    return Ok(PlanMergeCheck::Behind {
                                        base: base.to_owned(),
                                    });
                                }
                            }
                            let id = ready.number.to_string();
                            return Ok(if with_ci {
                                PlanMergeCheck::Ready(id)
                            } else {
                                PlanMergeCheck::WithoutCi(id)
                            });
                        }
                    }
                }
                Some("conflicts") => bail!("Azure DevOps reports merge conflicts"),
                Some(other @ ("rejectedByPolicy" | "failure")) => {
                    bail!("Azure DevOps can't merge the pull request ({other})")
                }
                _ => {}
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                let waited = crate::pulls::duration_words(wait.up_to);
                if let Some(names) = pending {
                    bail!(
                        "Azure DevOps' branch policies didn't pass in {waited}: {}",
                        names.join(", ")
                    );
                }
                bail!("Azure DevOps didn't report the pull request as mergeable in {waited}");
            }
            tokio::time::sleep(wait.every.min(deadline.saturating_duration_since(now))).await;
        }
    }

    /// `Some(true)` once the pull request completed at the ready head by this account (with
    /// a token, whose user Azure DevOps doesn't name here, at the ready head), `Some(false)`
    /// once it completed otherwise, `None` while it hasn't.
    async fn merged(&self, _slug: &str, ready: &ReadyPullRequest) -> Result<Option<bool>> {
        let pr = self.show(ready.number).await?;
        if state_of(&pr) != Some("MERGED") {
            return Ok(None);
        }
        let by = pr["closedBy"]["uniqueName"].as_str();
        let by_boss = source_commit(&pr) == Some(ready.head.as_str())
            && match &self.account {
                RepoAccount::AzLogin { user } => by.is_some_and(|by| by.eq_ignore_ascii_case(user)),
                _ => true,
            };
        Ok(Some(by_boss))
    }

    /// Completes the pull request at its ready head, with a merge commit: Azure DevOps
    /// refuses when its head moved. A refusal, or no completion in [`MERGE_WAIT`], is a
    /// [`MergeRefusal`].
    async fn merge(&self, _slug: &str, _id: &str, ready: &ReadyPullRequest) -> Result<()> {
        let body = json!({
            "status": "completed",
            "lastMergeSourceCommit": { "commitId": ready.head },
            "completionOptions": {
                "mergeStrategy": "noFastForward",
                "deleteSourceBranch": false,
                "transitionWorkItems": false,
                "mergeCommitMessage": format!("Merge pull request {}", ready.number),
            },
        });
        let route = [("pullRequestId", ready.number.to_string())];
        if let Err(error) = self
            .invoke("pullRequests", &route, "PATCH", Some(&body))
            .await
        {
            return Err(MergeRefusal::new(format!("{error:#}")).into());
        }
        let deadline = tokio::time::Instant::now() + MERGE_WAIT;
        loop {
            let pr = self.show(ready.number).await?;
            match (state_of(&pr), pr["mergeStatus"].as_str()) {
                (Some("MERGED"), _) if source_commit(&pr) == Some(ready.head.as_str()) => {
                    return Ok(());
                }
                (Some("MERGED"), _) => {
                    bail!("Azure DevOps completed the pull request at another head")
                }
                (Some("CLOSED"), _) => bail!("the pull request was abandoned"),
                (_, Some(failed @ ("conflicts" | "rejectedByPolicy" | "failure"))) => {
                    return Err(MergeRefusal::new(format!(
                        "Azure DevOps couldn't complete it ({failed})"
                    ))
                    .into());
                }
                _ => {}
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(MergeRefusal::new(
                    "Azure DevOps didn't complete the merge in 60 seconds",
                )
                .into());
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    async fn comment(&self, id: &str, body: &str) -> Result<()> {
        AzureRepos::comment(self, Self::number(id)?, body).await
    }
}

/// Runs `cli` (az) with `args`, as `account` with its `token`; its JSON answer.
pub(crate) async fn az_json(
    cli: &Cli,
    account: &RepoAccount,
    token: &str,
    args: &[&str],
) -> Result<Value> {
    let what: Vec<&str> = args
        .iter()
        .take_while(|arg| !arg.starts_with('-'))
        .copied()
        .collect();
    let mut cmd = cli.command(args);
    cmd.envs(account.az_env(token));
    let out = tokio::time::timeout(AZ_TIMEOUT, cli.run(&mut cmd))
        .await
        .map_err(|_| anyhow!("az {} didn't answer in 2 minutes", what.join(" ")))??;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        let said = crate::redact::redact(said.trim()).0;
        bail!(
            "az {} failed: {}",
            what.join(" "),
            crate::runs::one_line(&said)
        );
    }
    if out.stdout.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&out.stdout)
        .with_context(|| format!("reading the answer of az {}", what.join(" ")))
}

/// The most pipelines of a repository [`pipelines`] reads, each with an az call of its own.
pub const MAX_PIPELINES: usize = 20;

/// An Azure Pipelines pipeline that builds a repository on Azure Repos.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Pipeline {
    pub id: u64,
    pub name: String,
    /// The YAML file it runs, from the repository's root; `None`: a classic pipeline, which
    /// Azure Pipelines keeps itself.
    pub yaml: Option<String>,
}

/// The Azure Pipelines pipelines that build `azure`'s repository, as `account` with `token`
/// sees them: those `az pipelines list` lists for it, each with the YAML file it runs
/// (`az pipelines show`, as the list doesn't say), up to [`MAX_PIPELINES`]. With how many it
/// listed.
pub async fn pipelines(
    cli: &Cli,
    azure: &AzureRepo,
    account: &RepoAccount,
    token: &str,
) -> Result<(Vec<Pipeline>, usize)> {
    let organization = format!("--organization={}", azure.organization_url());
    let project = format!("--project={}", azure.project);
    let repository = format!("--repository={}", azure.repository);
    let listed = az_json(
        cli,
        account,
        token,
        &[
            "pipelines",
            "list",
            &organization,
            &project,
            &repository,
            "--repository-type=tfsgit",
            "--output",
            "json",
        ],
    )
    .await?;
    let listed = listed
        .as_array()
        .context("az pipelines list didn't answer a list")?;
    let mut found = Vec::new();
    for definition in listed.iter().take(MAX_PIPELINES) {
        let id = definition["id"]
            .as_u64()
            .context("az pipelines list answered a pipeline without its ID")?;
        let id_arg = format!("--id={id}");
        let shown = az_json(
            cli,
            account,
            token,
            &[
                "pipelines",
                "show",
                &id_arg,
                &organization,
                &project,
                "--output",
                "json",
            ],
        )
        .await?;
        let name = shown["name"]
            .as_str()
            .or_else(|| definition["name"].as_str())
            .unwrap_or_default();
        let yaml = shown["process"]["yamlFilename"]
            .as_str()
            .map(|file| plain(file.trim_start_matches('/')))
            .filter(|file| !file.is_empty());
        found.push(Pipeline {
            id,
            name: plain(name),
            yaml,
        });
    }
    Ok((found, listed.len()))
}

/// The policies of branch `branch` of `azure`'s repository, as `account` with `token` sees
/// them: the repository's ID (`az repos show`), then the branch's policy configurations
/// (`az repos policy list`), as az answers them. Changes nothing.
pub async fn branch_policies(
    cli: &Cli,
    azure: &AzureRepo,
    account: &RepoAccount,
    token: &str,
    branch: &str,
) -> Result<Value> {
    let organization = format!("--organization={}", azure.organization_url());
    let project = format!("--project={}", azure.project);
    let repository = format!("--repository={}", azure.repository);
    let shown = az_json(
        cli,
        account,
        token,
        &[
            "repos",
            "show",
            &organization,
            &project,
            &repository,
            "--output",
            "json",
        ],
    )
    .await?;
    let id = shown["id"]
        .as_str()
        .filter(|id| !id.is_empty() && !id.starts_with('-'))
        .context("az repos show didn't answer the repository's ID")?;
    let id = format!("--repository-id={id}");
    let branch = format!("--branch=refs/heads/{branch}");
    az_json(
        cli,
        account,
        token,
        &[
            "repos",
            "policy",
            "list",
            &organization,
            &project,
            &id,
            &branch,
            "--output",
            "json",
        ],
    )
    .await
}

/// `text` as Azure DevOps gave it, on one line and without control characters.
fn plain(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    crate::runs::one_line(&text)
}

/// Whether `name` can be an Azure DevOps user's sign-in name, as a step names them in
/// `reviewers=` and az takes them: an email address, of letters, digits and `.`, `_`, `+` or
/// `-` before its `@`, and a domain of at least two parts after it; at most 254 characters.
pub fn user_ok(name: &str) -> bool {
    let Some((local, domain)) = name.split_once('@') else {
        return false;
    };
    let part_ok = |part: &str| {
        !part.is_empty()
            && part.len() <= 63
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !part.starts_with('-')
            && !part.ends_with('-')
    };
    name.len() <= 254
        && !local.is_empty()
        && local.len() <= 64
        && local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
        && !local.starts_with(['.', '-'])
        && !local.ends_with('.')
        && domain.split('.').count() >= 2
        && domain.split('.').all(part_ok)
}

/// Files az reads what Proofkin writes from, in a folder of their own that goes when dropped.
pub(crate) struct AzFiles {
    dir: PathBuf,
}

impl AzFiles {
    pub(crate) fn new() -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("proofkin-az-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("creating {} for the Azure CLI", dir.display()))?;
        Ok(Self { dir })
    }

    pub(crate) fn write(&self, name: &str, text: &str) -> Result<PathBuf> {
        let path = self.dir.join(name);
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(path)
    }
}

impl Drop for AzFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The URL of the clone's `origin`, if it has one.
async fn origin_url(dir: &Path) -> Option<String> {
    if dir.as_os_str().is_empty() {
        return None;
    }
    let out = tokio::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["remote", "get-url", "origin"])
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// `OPEN`, `MERGED` or `CLOSED`, as GitHub names the states Azure DevOps calls active,
/// completed and abandoned.
fn state_of(pr: &Value) -> Option<&'static str> {
    match pr["status"].as_str()? {
        "active" => Some("OPEN"),
        "completed" => Some("MERGED"),
        "abandoned" => Some("CLOSED"),
        _ => None,
    }
}

/// The commit the pull request's source branch was at when Azure DevOps last merged it.
fn source_commit(pr: &Value) -> Option<&str> {
    pr["lastMergeSourceCommit"]["commitId"].as_str()
}

/// The branch a `refs/heads/...` name names.
fn branch_of(name: &Value) -> Option<&str> {
    name.as_str()?.strip_prefix("refs/heads/")
}

/// The route of review thread `thread` (`<number>:<thread>`): its pull request and its own
/// number.
fn thread_route(thread: &str) -> Result<[(&'static str, String); 2]> {
    let parts = thread
        .split_once(':')
        .and_then(|(number, id)| Some((number.parse::<u64>().ok()?, id.parse::<u64>().ok()?)));
    let (number, id) =
        parts.with_context(|| format!("{thread:?} isn't an Azure DevOps review thread"))?;
    Ok([
        ("pullRequestId", number.to_string()),
        ("threadId", id.to_string()),
    ])
}

/// The pull request's state as [`crate::pulls::PullRequests::status`] reports it.
fn status_of(pr: &Value, number: u64) -> Status {
    let head = (|| {
        if !pr["forkSource"].is_null() {
            return None;
        }
        Some(PullHead {
            id: number.to_string(),
            branch: branch_of(&pr["sourceRefName"])?.to_owned(),
            commit: source_commit(pr)?.to_owned(),
        })
    })();
    let merge_status = pr["mergeStatus"].as_str();
    let base = branch_of(&pr["targetRefName"]).map(str::to_owned);
    let conflict = (|| {
        let head = head.as_ref()?;
        if merge_status != Some("conflicts") {
            return None;
        }
        Some(Conflict {
            id: head.id.clone(),
            base: base.clone()?,
            base_commit: pr["lastMergeTargetCommit"]["commitId"].as_str()?.to_owned(),
            branch: head.branch.clone(),
            head_commit: head.commit.clone(),
        })
    })();
    let draft = pr["isDraft"].as_bool() == Some(true);
    let merge_state = if draft {
        Some("DRAFT")
    } else {
        match merge_status {
            Some("succeeded") => Some("CLEAN"),
            Some("conflicts") => Some("DIRTY"),
            Some("rejectedByPolicy") => Some("BLOCKED"),
            _ => None,
        }
    };
    Status {
        state: state_of(pr).unwrap_or("OPEN").to_owned(),
        conflict,
        head,
        base,
        merge_state: merge_state.map(str::to_owned),
        is_draft: draft,
        draft_mergeable: draft && merge_status == Some("succeeded"),
        checks_pending_or_failed: false,
        checks_failed: false,
        checks_cancelled: None,
        checks_replaced: false,
        own_status: None,
        ci_started: false,
        work_item_linking_unapproved: false,
    }
}

/// Whether a branch policy's configuration counts when Azure DevOps completes a pull request:
/// unless it says it is optional, disabled or deleted.
pub(crate) fn blocking(config: &Value) -> bool {
    config["isBlocking"].as_bool() != Some(false)
        && config["isEnabled"].as_bool() != Some(false)
        && config["isDeleted"].as_bool() != Some(true)
}

/// Whether a branch policy's configuration is a build validation.
pub(crate) fn is_build_policy(config: &Value) -> bool {
    config["type"]["id"]
        .as_str()
        .is_some_and(|id| id.eq_ignore_ascii_case(BUILD_POLICY))
        || config["type"]["displayName"].as_str() == Some("Build")
}

/// Whether a blocking work item linking policy (Check for linked work items) in a pull request's
/// policy `evaluations` (as `az repos pr policy list` lists them) applies to it and hasn't
/// approved it (see [`Status::work_item_linking_unapproved`]).
fn linking_unapproved(evaluations: &Value) -> bool {
    evaluations
        .as_array()
        .into_iter()
        .flatten()
        .any(|evaluation| {
            let config = &evaluation["configuration"];
            let linking = config["type"]["id"]
                .as_str()
                .is_some_and(|id| id.eq_ignore_ascii_case(WORK_ITEM_LINKING_POLICY))
                || config["type"]["displayName"].as_str() == Some("Work item linking");
            linking
                && blocking(config)
                && !matches!(
                    evaluation["status"].as_str(),
                    Some("approved" | "notApplicable")
                )
        })
}

/// How the blocking branch policies stand in their `evaluations` (as
/// `az repos pr policy list` lists them). A policy counts unless it says it is optional,
/// disabled or deleted; it passes once it approved the pull request or doesn't apply to it;
/// a build whose result expired evaluates again.
fn policies_of(evaluations: &Value) -> Result<Policies> {
    let evaluations = evaluations
        .as_array()
        .context("Azure DevOps didn't list the pull request's policy evaluations")?;
    let (mut pending, mut rejected) = (Vec::new(), Vec::new());
    for evaluation in evaluations {
        let config = &evaluation["configuration"];
        if !blocking(config) {
            continue;
        }
        let expired = evaluation["context"]["isExpired"].as_bool() == Some(true);
        match evaluation["status"].as_str() {
            Some("approved" | "notApplicable") if !expired => {}
            Some("rejected" | "broken") => rejected.push(policy_name(config)),
            _ => pending.push(policy_name(config)),
        }
    }
    Ok(if !rejected.is_empty() {
        Policies::Rejected(rejected)
    } else if !pending.is_empty() {
        Policies::Pending(pending)
    } else {
        Policies::Passed
    })
}

/// The blocking build validations that apply to a pull request, in its policy `evaluations`
/// (as `az repos pr policy list` lists them): its checks. A build validation has a build on the
/// head while it is queued with one, running or done; it has none when Azure DevOps couldn't
/// queue it (`broken`), its result expired, its build ran on an earlier merge, or none was
/// queued yet.
fn builds_of(evaluations: &Value) -> Result<Vec<Build>> {
    let evaluations = evaluations
        .as_array()
        .context("Azure DevOps didn't list the pull request's policy evaluations")?;
    Ok(evaluations
        .iter()
        .filter(|evaluation| {
            let config = &evaluation["configuration"];
            blocking(config)
                && is_build_policy(config)
                && evaluation["status"].as_str() != Some("notApplicable")
        })
        .map(|evaluation| {
            let config = &evaluation["configuration"];
            let context = &evaluation["context"];
            let state = match evaluation["status"].as_str() {
                Some("broken") => BuildState::NotStarted {
                    why: "Azure DevOps couldn't queue its build",
                    now: true,
                },
                _ if context["isExpired"].as_bool() == Some(true) => BuildState::NotStarted {
                    why: "its last build's result expired",
                    now: true,
                },
                _ if context["buildIsNotCurrent"].as_bool() == Some(true) => {
                    BuildState::NotStarted {
                        why: "its last build ran on an earlier merge of the pull request",
                        now: false,
                    }
                }
                Some("approved") => BuildState::Passed,
                Some("rejected") => BuildState::Failed,
                Some("running") => BuildState::Running,
                _ if !context["buildId"].is_null() => BuildState::Running,
                _ if config["settings"]["manualQueueOnly"].as_bool() == Some(true) => {
                    BuildState::NotStarted {
                        why: "it is queued only by hand",
                        now: true,
                    }
                }
                _ => BuildState::NotStarted {
                    why: "no build of it was queued",
                    now: false,
                },
            };
            let current = context["buildIsNotCurrent"].as_bool() != Some(true);
            let merged_result = match (evaluation["status"].as_str(), &state) {
                (Some("approved"), _) if current => "SUCCESS",
                (Some("rejected"), _) if current => "FAILURE",
                (_, BuildState::Running) => "IN_PROGRESS",
                _ => "EXPECTED",
            };
            Build {
                name: policy_name(config).replace('`', "'"),
                evaluation: evaluation["evaluationId"]
                    .as_str()
                    .filter(|id| !id.is_empty() && !id.starts_with('-'))
                    .map(str::to_owned),
                build: context["buildId"].as_u64().and_then(NonZeroU64::new),
                state,
                merged_result,
            }
        })
        .collect())
}

/// `status` with `builds` as its checks: CI started once each has a build on the head, and
/// they pass once each passed. Without any, as in a repository without CI, none started.
fn with_builds(mut status: Status, builds: &[Build]) -> Status {
    status.ci_started = !builds.is_empty()
        && builds
            .iter()
            .all(|build| !matches!(build.state, BuildState::NotStarted { .. }));
    status.checks_failed = builds.iter().any(|build| build.state == BuildState::Failed);
    status.checks_pending_or_failed = builds.iter().any(|build| build.state != BuildState::Passed);
    status
}

/// The `builds` that didn't run on the head the step first saw `waited` ago: at once those
/// Azure DevOps says so of, and after `wait` those with no build.
fn stalled_builds(builds: &[Build], waited: Duration, wait: Duration) -> Vec<StalledBuild> {
    builds
        .iter()
        .filter_map(|build| match build.state {
            BuildState::NotStarted { why, now } if now || waited >= wait => Some(StalledBuild {
                name: build.name.clone(),
                why: if now {
                    why.to_owned()
                } else {
                    format!("{why} in {}", crate::pulls::duration_words(wait))
                },
                evaluation: build.evaluation.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// A branch policy's name, as the boss's words give it: its kind ("Build", "Required
/// reviewers"), and the name its configuration gives it, if any.
pub(crate) fn policy_name(config: &Value) -> String {
    let kind = config["type"]["displayName"]
        .as_str()
        .filter(|kind| !kind.trim().is_empty())
        .unwrap_or("a branch policy");
    let name = match config["settings"]["displayName"].as_str() {
        Some(name) if !name.trim().is_empty() => format!("{kind} ({})", name.trim()),
        _ => kind.to_owned(),
    };
    name.replace(char::is_control, " ")
        .chars()
        .take(100)
        .collect()
}

/// `status` of a pull request Azure DevOps could merge, held while its blocking branch
/// policies haven't all passed, or while one of its `builds` passed only on an earlier merge.
fn held_by(mut status: Status, policies: &Policies, builds: &[Build]) -> Status {
    match policies {
        Policies::Passed if builds.iter().all(|build| build.state == BuildState::Passed) => {}
        Policies::Passed | Policies::Pending(_) => {
            status.merge_state = Some(POLICIES_PENDING.to_owned());
        }
        Policies::Rejected(_) => status.merge_state = Some(POLICY_REJECTED.to_owned()),
    }
    status
}

/// `body`, cut to what Azure DevOps keeps of a description, saying so when it is cut.
fn fit_description(body: &str) -> String {
    if body.chars().count() <= MAX_DESCRIPTION {
        return body.to_owned();
    }
    let note = "\n\n…(cut: Azure DevOps keeps 4000 characters of a description)";
    let keep = MAX_DESCRIPTION - note.chars().count();
    format!("{}{note}", body.chars().take(keep).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_azure_pull_request_reads_as_github_states_and_merge_states() {
        let head = "a".repeat(40);
        let mut pr = json!({
            "pullRequestId": 7,
            "status": "active",
            "isDraft": false,
            "sourceRefName": "refs/heads/p2p/boss/1",
            "targetRefName": "refs/heads/main",
            "lastMergeSourceCommit": { "commitId": head },
            "lastMergeTargetCommit": { "commitId": "b".repeat(40) },
            "mergeStatus": "succeeded",
        });
        let status = status_of(&pr, 7);
        assert_eq!(status.state, "OPEN");
        assert_eq!(status.merge_state.as_deref(), Some("CLEAN"));
        let tip = status.head.unwrap();
        assert_eq!((tip.id.as_str(), tip.branch.as_str()), ("7", "p2p/boss/1"));
        assert_eq!(status.base.as_deref(), Some("main"));
        // Without a build validation on its head, the step waits for checks to start, as in a
        // repository without CI.
        assert_eq!(
            status_of(&pr, 7).merge_wait().as_deref(),
            Some(crate::pulls::CHECKS_TO_START)
        );

        pr["mergeStatus"] = json!("conflicts");
        let conflicting = status_of(&pr, 7);
        assert_eq!(conflicting.merge_state.as_deref(), Some("DIRTY"));
        assert_eq!(conflicting.conflict.unwrap().base_commit, "b".repeat(40));

        pr["isDraft"] = json!(true);
        pr["mergeStatus"] = json!("succeeded");
        assert!(status_of(&pr, 7).can_mark_ready());
        pr["status"] = json!("completed");
        assert_eq!(status_of(&pr, 7).state, "MERGED");
        pr["status"] = json!("abandoned");
        assert_eq!(status_of(&pr, 7).state, "CLOSED");
        // A pull request from a fork has no head in the linked repository.
        pr["forkSource"] = json!({ "name": "refs/heads/x" });
        assert!(status_of(&pr, 7).head.is_none());
    }

    /// The account the fake az has signed in: the step's and the boss's.
    const USER: &str = "worker@example.com";
    /// A reviewer the step asked for, by their Azure DevOps name.
    const REVIEWER: &str = "reviewer@example.com";

    /// The tests' fake Azure CLI (`tests/fixtures/azure_repos_az.cjs`), run with node, with its
    /// state in a folder of its own.
    struct FakeAz {
        dir: tempfile::TempDir,
    }

    impl FakeAz {
        fn new(state: Value) -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(
                dir.path().join("fake-az.cjs"),
                include_str!("../tests/fixtures/azure_repos_az.cjs"),
            )
            .unwrap();
            let fake = Self { dir };
            fake.write(&state);
            fake
        }

        fn write(&self, state: &Value) {
            std::fs::write(self.dir.path().join("state.json"), state.to_string()).unwrap();
        }

        fn state(&self) -> Value {
            let text = std::fs::read_to_string(self.dir.path().join("state.json")).unwrap();
            serde_json::from_str(&text).unwrap()
        }

        fn change(&self, change: impl FnOnce(&mut Value)) {
            let mut state = self.state();
            change(&mut state);
            self.write(&state);
        }

        fn lines(&self, name: &str) -> Vec<Value> {
            std::fs::read_to_string(self.dir.path().join(name))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        /// Azure Repos' acme/app/app through the fake, with its az login account.
        fn repos(&self) -> AzureRepos {
            let azure = AzureRepo::of_linked("dev.azure.com", "acme/app/app").unwrap();
            let script = self.dir.path().join("fake-az.cjs");
            AzureRepos {
                repo: Repo {
                    name: "app".into(),
                    slug: azure.slug(),
                    host: "dev.azure.com".into(),
                    path: PathBuf::new(),
                    branch: "main".into(),
                },
                azure,
                account: RepoAccount::AzLogin { user: USER.into() },
                token: String::new(),
                cli: Cli::az_with_program("node", vec![script.display().to_string()]),
            }
        }
    }

    /// Pull request 7, active, from the step's branch at `head`, which Azure DevOps can merge.
    fn active_pull_request(head: &str) -> Value {
        json!({
            "pullRequestId": 7,
            "status": "active",
            "isDraft": false,
            "sourceRefName": "refs/heads/p2p/boss/1",
            "targetRefName": "refs/heads/main",
            "lastMergeSourceCommit": { "commitId": head },
            "lastMergeTargetCommit": { "commitId": "b".repeat(40) },
            "mergeStatus": "succeeded",
            "repository": { "name": "app", "project": { "name": "app" } },
            "closedBy": null,
        })
    }

    /// A branch policy's evaluation, as `az repos pr policy list` lists it.
    fn policy(kind: &str, name: Option<&str>, blocking: bool, status: &str) -> Value {
        json!({
            "configuration": {
                "isBlocking": blocking,
                "isEnabled": true,
                "isDeleted": false,
                "type": { "displayName": kind },
                "settings": name.map_or_else(|| json!({}), |name| json!({ "displayName": name })),
            },
            "status": status,
        })
    }

    /// A review thread a person started on `path` at `line`.
    fn thread(id: u64, path: &str, line: u64, author: &str, text: &str) -> Value {
        json!({
            "id": id,
            "status": "active",
            "isDeleted": false,
            "threadContext": { "filePath": format!("/{path}"), "rightFileStart": { "line": line } },
            "comments": [{
                "id": 1,
                "parentCommentId": 0,
                "commentType": "text",
                "content": text,
                "author": { "uniqueName": author },
            }],
        })
    }

    #[test]
    fn only_blocking_branch_policies_hold_an_azure_pull_request_until_each_passes() {
        let read = |evaluations: Vec<Value>| policies_of(&Value::Array(evaluations)).unwrap();
        let mut disabled = policy("Build", Some("nightly"), true, "rejected");
        disabled["configuration"]["isEnabled"] = json!(false);
        assert_eq!(
            read(vec![
                policy("Required reviewers", None, true, "approved"),
                policy("Work item linking", None, true, "notApplicable"),
                policy("Build", Some("lint"), false, "rejected"),
                disabled,
            ]),
            Policies::Passed
        );
        // A build queued or running, or one whose result expired, still evaluates it.
        let mut expired = policy("Build", Some("CI"), true, "approved");
        expired["context"] = json!({ "isExpired": true });
        assert_eq!(
            read(vec![
                policy("Minimum number of reviewers", None, true, "running"),
                expired,
                policy("Build", None, true, "queued"),
            ]),
            Policies::Pending(vec![
                "Minimum number of reviewers".into(),
                "Build (CI)".into(),
                "Build".into(),
            ])
        );
        // A rejection outweighs what still evaluates.
        assert_eq!(
            read(vec![
                policy("Build", Some("CI"), true, "queued"),
                policy("Required reviewers", None, true, "rejected"),
                policy("Build", Some("CI"), true, "broken"),
            ]),
            Policies::Rejected(vec!["Required reviewers".into(), "Build (CI)".into()])
        );
        assert!(policies_of(&json!({ "value": [] })).is_err());
    }

    async fn check(
        azure: &AzureRepos,
        ready: &ReadyPullRequest,
        up_to: Duration,
    ) -> Result<PlanMergeCheck> {
        let wait = ChecksWait {
            every: Duration::from_millis(10),
            up_to,
        };
        azure
            .check_ready(
                "dev.azure.com",
                "acme/app/app",
                "p2p/boss/1",
                ready,
                wait,
                false,
                None,
                &LabeledChecks::default(),
            )
            .await
    }

    /// Issue #1396: the boss merges a pull request on Azure Repos only once its blocking branch
    /// policies (required reviewers, build validation) pass, and the step reports it ready
    /// only then: while one still evaluates it, both wait, and once one rejected it, the boss
    /// leaves it at once and the step waits for a person. An optional policy holds nothing.
    #[tokio::test]
    async fn the_boss_merges_an_azure_pull_request_once_its_branch_policies_pass_and_not_while_one_is_pending_or_rejected()
     {
        let head = "a".repeat(40);
        let fake = FakeAz::new(json!({
            "user": USER,
            "prs": [active_pull_request(&head)],
            "policies": [
                policy("Required reviewers", None, true, "approved"),
                policy("Build", Some("CI"), true, "running"),
                policy("Comment requirements", None, false, "rejected"),
            ],
        }));
        let azure = fake.repos();
        let key = crate::SecretKey::generate();
        let mut checked = crate::evidence::Evidence::new(
            crate::evidence::EvidenceKind::Task,
            "worker",
            key.public(),
            key.public(),
            1,
        );
        checked.git = Some(
            serde_json::from_value(json!({
                "branch": "p2p/boss/1",
                "base": "b".repeat(40),
                "commit": head,
                "files": ["README.md"],
                "patch_sha256": null,
            }))
            .unwrap(),
        );
        let ready = ReadyPullRequest {
            url: azure.azure.pull_request_url(7),
            number: 7,
            head: head.clone(),
            without_ci: Some(Box::new(checked)),
        };

        // While the build runs, the step waits for it, and the boss doesn't merge.
        let status = azure.status(7).await.unwrap();
        assert_eq!(
            status.merge_wait().as_deref(),
            Some(crate::pulls::POLICIES_PENDING_WAIT)
        );
        let error = check(&azure, &ready, Duration::from_millis(300))
            .await
            .err()
            .expect("the boss merges while a policy is pending");
        let said = format!("{error:#}");
        assert!(
            said.contains("branch policies didn't pass in") && said.contains("Build (CI)"),
            "{said}"
        );
        assert!(!said.contains("Comment requirements"), "{said}");

        // Once the build failed, the boss leaves it at once, and the step waits for a person.
        fake.change(|state| state["policies"][1]["status"] = json!("rejected"));
        let status = azure.status(7).await.unwrap();
        assert_eq!(
            status.merge_wait().as_deref(),
            Some(crate::pulls::POLICY_REJECTED_WAIT)
        );
        let started = std::time::Instant::now();
        let error = check(&azure, &ready, Duration::from_secs(120))
            .await
            .err()
            .expect("the boss merges a pull request a policy rejected");
        assert!(
            format!("{error:#}").contains("branch policies rejected the pull request: Build (CI)"),
            "{error:#}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "it didn't wait"
        );
        assert!(fake.lines("merges.jsonl").is_empty());

        // Built again, the build passes while the boss waits: it merges then, at the head, on
        // CI, the build that passed.
        fake.change(|state| {
            state["policies"][1]["status"] = json!("running");
            let listed = state["policyLists"].as_u64().unwrap();
            state["policiesPassAfter"] = json!(listed + 2);
        });
        let checked = check(&azure, &ready, Duration::from_secs(120)).await;
        match &checked {
            Ok(PlanMergeCheck::Ready(id)) => assert_eq!(id, "7"),
            Ok(_) => panic!("the boss didn't merge on the build that passed"),
            Err(error) => panic!("{error:#}"),
        }
        assert_eq!(
            fake.state()["policyLists"],
            fake.state()["policiesPassAfter"],
            "the boss asked again until the build passed"
        );
        // The step reports it ready then: its build validation, its CI, passed.
        let status = azure.status(7).await.unwrap();
        assert_eq!(status.merge_wait(), None);
        azure.merge("acme/app/app", "7", &ready).await.unwrap();
        let merges = fake.lines("merges.jsonl");
        assert_eq!(merges.len(), 1, "{merges:?}");
        assert_eq!(
            merges[0]["lastMergeSourceCommit"]["commitId"],
            head.as_str()
        );
        assert!(merges[0]["bypassPolicy"].is_null(), "{}", merges[0]);
        assert_eq!(
            azure.merged("acme/app/app", &ready).await.unwrap(),
            Some(true)
        );
    }

    /// Issue #1396: a review round on Azure Repos reads the pull request's active comment
    /// threads as it reads GitHub's review threads (Azure DevOps' own threads, such as votes,
    /// aren't review comments), answers each in its thread as Proofkin's own reply, resolves
    /// the one it fixed, and leaves the one it declined open: the next round doesn't answer
    /// it again, and the boss doesn't merge while it is open.
    #[tokio::test]
    async fn a_review_round_on_azure_repos_answers_a_reviewers_thread_and_resolves_it_once_fixed() {
        let fake = FakeAz::new(json!({
            "user": USER,
            "prs": [active_pull_request(&"a".repeat(40))],
            "threads": { "7": [
                {
                    "id": 1,
                    "isDeleted": false,
                    "comments": [{
                        "id": 1,
                        "commentType": "system",
                        "content": "reviewer@example.com voted 10",
                        "author": { "uniqueName": REVIEWER },
                    }],
                },
                thread(2, "README.md", 1, REVIEWER, "Say what the app does."),
                thread(3, "src/main.rs", 4, REVIEWER, "Rename this."),
            ]},
        }));
        let azure = fake.repos();
        let mut threads = azure.review_threads(7, true).await.unwrap();
        // The round acts on the reviewers the step asked for, by their Azure DevOps names.
        threads.hold_others(&[REVIEWER.to_owned()]);
        assert_eq!(threads.unresolved, 2);
        assert!(threads.held.is_empty() && threads.replied.is_empty());
        let found: Vec<(&str, String)> = threads
            .candidates
            .iter()
            .map(|thread| (thread.id.as_str(), thread.location()))
            .collect();
        assert_eq!(
            found,
            [
                ("7:2", "README.md:1".to_owned()),
                ("7:3", "src/main.rs:4".to_owned())
            ]
        );
        // What the round's model is shown of the thread.
        let shown = serde_json::to_value(&threads.candidates[0]).unwrap();
        assert_eq!(shown["path"], "README.md");
        assert_eq!(shown["line"], 1);
        assert_eq!(shown["comments"][0]["body"], "Say what the app does.");
        assert_eq!(shown["comments"][0]["author"]["login"], REVIEWER);

        let fixed = "Fixed in `abc1234`: the README says what the app does.";
        azure.reply_to_review("7:2", fixed).await.unwrap();
        azure.resolve_review("7:2").await.unwrap();
        azure
            .reply_to_review("7:3", "Not changed: the name is the API's.")
            .await
            .unwrap();

        let state = fake.state();
        let answered = &state["threads"]["7"][1];
        assert_eq!(answered["status"], "fixed");
        let reply = &answered["comments"][1];
        assert_eq!(reply["parentCommentId"], 1);
        assert_eq!(reply["commentType"], "text");
        assert_eq!(reply["author"]["uniqueName"], USER);
        assert_eq!(
            reply["content"],
            crate::pulls::reviews::reply_body(fixed).as_str()
        );
        assert_eq!(state["threads"]["7"][2]["status"], "active");
        assert_eq!(
            state["threads"]["7"][2]["comments"][1]["parentCommentId"],
            1
        );

        let mut after = azure.review_threads(7, false).await.unwrap();
        after.hold_others(&[REVIEWER.to_owned()]);
        assert_eq!(after.unresolved, 1);
        assert!(after.candidates.is_empty());
        let replied: Vec<&str> = after.replied.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(replied, ["7:3"]);
        assert!(azure.has_open_thread(7).await.unwrap());
    }

    /// Issue #1894: on Azure Repos, a reviewer a step names by email is added to its pull
    /// request as an optional reviewer with `az repos pr reviewer add`, and a required one is
    /// then made required through the REST API, as az can't; a user Azure DevOps can't find
    /// isn't added, and says why. A guest whose uniqueName isn't their email is added, but can't
    /// be made required: they review it as an optional reviewer, and the answer says why. Its
    /// labels become the pull request's tags, each confirmed; one Azure DevOps refuses stops the
    /// rest, and its error names the tags that went on before it.
    #[tokio::test]
    async fn azure_devops_users_become_optional_or_required_reviewers_and_labels_become_tags() {
        const GUEST: &str = "guest_partner.example#EXT#@acme.onmicrosoft.com";
        let fake = FakeAz::new(json!({
            "user": USER,
            "users": [
                REVIEWER,
                "lead@example.com",
                { "email": "guest@partner.example", "uniqueName": GUEST },
            ],
            "refusedTags": ["blocked"],
            "prs": [active_pull_request(&"a".repeat(40))],
        }));
        let azure = fake.repos();
        assert_eq!(
            azure.request_reviewer(7, REVIEWER, false).await.unwrap(),
            None
        );
        assert_eq!(
            azure
                .request_reviewer(7, "LEAD@example.com", true)
                .await
                .unwrap(),
            None
        );
        let error = azure
            .request_reviewer(7, "nobody@example.com", true)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("Could not resolve identity: nobody@example.com"),
            "{error:#}"
        );
        let why = azure
            .request_reviewer(7, "guest@partner.example", true)
            .await
            .unwrap();
        assert_eq!(
            why.as_deref(),
            Some(
                "Azure DevOps didn't list guest@partner.example among the pull request's reviewers"
            )
        );
        let state = fake.state();
        let reviewers: Vec<(String, bool)> = state["prs"][0]["reviewers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["uniqueName"].as_str().unwrap().to_owned(),
                    r["isRequired"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            reviewers,
            [
                (REVIEWER.to_owned(), false),
                ("lead@example.com".to_owned(), true),
                (GUEST.to_owned(), false),
            ]
        );
        let put: Vec<Value> = fake
            .lines("invoked.jsonl")
            .into_iter()
            .filter(|call| call["resource"] == "pullRequestReviewers")
            .collect();
        assert_eq!(put.len(), 1, "{put:?}");
        assert_eq!(put[0]["method"], "PUT");
        assert_eq!(put[0]["route"]["reviewerId"], "id-lead@example.com");

        azure
            .add_labels(7, &["windows".into(), "ci".into()])
            .await
            .unwrap();
        let tags: Vec<String> = fake.state()["prs"][0]["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tag| tag["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(tags, ["windows", "ci"]);
        let tagged: Vec<Value> = fake
            .lines("invoked.jsonl")
            .into_iter()
            .filter(|call| call["resource"] == "pullRequestLabels")
            .map(|call| call["body"].clone())
            .collect();
        assert_eq!(
            tagged,
            [json!({ "name": "windows" }), json!({ "name": "ci" })]
        );

        // A tag Azure DevOps refuses stops the rest, and the error names those that went on.
        let error = azure
            .add_labels(7, &["deploy".into(), "blocked".into(), "never".into()])
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(
            error.contains("tagged it with deploy only, not with blocked")
                && error.contains("The tag blocked is not allowed"),
            "{error}"
        );
        let tags: Vec<String> = fake.state()["prs"][0]["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tag| tag["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(tags, ["windows", "ci", "deploy"]);
    }

    /// A blocking build validation's evaluation, with its policy evaluation's ID and its
    /// context (its build, whether its result expired).
    fn build(name: &str, evaluation: &str, status: &str, context: Value) -> Value {
        let mut build = policy("Build", Some(name), true, status);
        build["configuration"]["type"]["id"] = json!(BUILD_POLICY);
        build["evaluationId"] = json!(evaluation);
        build["context"] = context;
        build
    }

    /// The signed record of the checks the folder's agent ran without CI on `head`.
    fn checks_without_ci(head: &str) -> crate::evidence::Evidence {
        let key = crate::SecretKey::generate();
        let mut checked = crate::evidence::Evidence::new(
            crate::evidence::EvidenceKind::Task,
            "worker",
            key.public(),
            key.public(),
            1,
        );
        checked.git = Some(
            serde_json::from_value(json!({
                "branch": "p2p/boss/1",
                "base": "b".repeat(40),
                "commit": head,
                "files": ["README.md"],
                "patch_sha256": null,
            }))
            .unwrap(),
        );
        checked
    }

    /// Issue #1396, part 3: an Azure Repos pull request's blocking build validations are its
    /// checks, as GitHub's checks are a GitHub pull request's: CI started once each has a build
    /// on the head, it is pending while one runs, failing once one failed, and the step sees
    /// which one (the check a CI round is for); once each passed the step reports it ready, and
    /// the boss merges it on CI. Optional and not applicable build validations aren't checks.
    /// A pull request none applies to has no CI: the step waits for checks to start, and the
    /// boss merges it only on the record of the checks its folder's agent ran without CI.
    #[tokio::test]
    async fn the_build_validation_runs_of_an_azure_pull_request_are_its_checks() {
        use crate::protocol::Ci;
        let head = "a".repeat(40);
        let mut optional = build("nightly", "e-nightly", "rejected", json!({ "buildId": 3 }));
        optional["configuration"]["isBlocking"] = json!(false);
        let fake = FakeAz::new(json!({
            "user": USER,
            "prs": [active_pull_request(&head)],
            "policies": [
                policy("Required reviewers", None, true, "approved"),
                build("CI", "e-ci", "running", json!({ "buildId": 1 })),
                build("lint", "e-lint", "approved", json!({ "buildId": 2 })),
                optional,
                build("docs", "e-docs", "notApplicable", json!({})),
            ],
        }));
        let azure = fake.repos();

        // While a build runs, CI started and is pending: the step waits, and none failed.
        let status = azure.status(7).await.unwrap();
        assert!(status.ci_started);
        assert_eq!(status.ci(), Ci::Pending);
        assert_eq!(
            status.merge_wait().as_deref(),
            Some(crate::pulls::POLICIES_PENDING_WAIT)
        );
        assert!(azure.failed_build(7).await.unwrap().is_none());

        // Once it failed, CI is failing, and the step sees which build failed.
        fake.change(|state| state["policies"][1]["status"] = json!("rejected"));
        let status = azure.status(7).await.unwrap();
        assert!(status.checks_failed && status.checks_pending_or_failed);
        assert_eq!(status.ci(), Ci::Failing);
        let failed = azure.failed_build(7).await.unwrap();
        assert_eq!(
            failed.map(|check| check.name).as_deref(),
            Some("Build (CI)")
        );

        // Once each passed, CI passed: the step reports it ready, and the boss merges on CI.
        fake.change(|state| state["policies"][1]["status"] = json!("approved"));
        let status = azure.status(7).await.unwrap();
        assert_eq!(status.ci(), Ci::Passing);
        assert_eq!(status.merge_wait(), None);
        let ready = ReadyPullRequest {
            url: azure.azure.pull_request_url(7),
            number: 7,
            head: head.clone(),
            without_ci: None,
        };
        match check(&azure, &ready, Duration::from_millis(300)).await {
            Ok(PlanMergeCheck::Ready(id)) => assert_eq!(id, "7"),
            Ok(_) => panic!("the boss didn't merge on the builds that passed"),
            Err(error) => panic!("{error:#}"),
        }

        // None applies: no CI. The step waits for checks to start, as without CI, and the boss
        // merges only on the record of the checks the folder's agent ran.
        fake.change(|state| {
            state["policies"] = json!([
                policy("Required reviewers", None, true, "approved"),
                build("docs", "e-docs", "notApplicable", json!({})),
            ]);
        });
        let status = azure.status(7).await.unwrap();
        assert!(!status.ci_started);
        assert_eq!(
            status.merge_wait().as_deref(),
            Some(crate::pulls::CHECKS_TO_START)
        );
        let error = check(&azure, &ready, Duration::from_millis(300))
            .await
            .err()
            .expect("the boss merges without CI or the folder's checks");
        assert!(
            format!("{error:#}").contains("no Azure Pipelines build validation applies"),
            "{error:#}"
        );
        let ready = ReadyPullRequest {
            without_ci: Some(Box::new(checks_without_ci(&head))),
            ..ready
        };
        match check(&azure, &ready, Duration::from_millis(300)).await {
            Ok(PlanMergeCheck::WithoutCi(id)) => assert_eq!(id, "7"),
            Ok(_) => panic!("the boss merged on CI that didn't run"),
            Err(error) => panic!("{error:#}"),
        }
    }

    /// Issue #1396, part 3: a build validation that didn't run on an Azure Repos pull request's
    /// head is CI that didn't start, as #1367 tells it on GitHub: at once when its result
    /// expired or Azure DevOps couldn't queue it, and once the wait for CI to start is over
    /// when no build of it was queued. The step's words name each build and why; queued again
    /// (`az repos pr policy queue`, by its evaluation), each has a build, and CI started.
    #[tokio::test]
    async fn an_azure_build_validation_that_didnt_start_is_reported_and_queued_again() {
        use crate::protocol::Ci;
        let head = "a".repeat(40);
        let fake = FakeAz::new(json!({
            "user": USER,
            "prs": [active_pull_request(&head)],
            "policies": [
                build("CI", "e-ci", "approved", json!({ "buildId": 1, "isExpired": true })),
                build("lint", "e-lint", "queued", json!({})),
                build("docs", "e-docs", "running", json!({ "buildId": 2 })),
            ],
        }));
        let azure = fake.repos();
        let wait = Duration::from_secs(600);

        // A build whose result expired didn't run on the head: CI didn't start, said at once.
        let status = azure.status(7).await.unwrap();
        assert!(!status.ci_started);
        assert_eq!(status.ci(), Ci::NotStarted);
        assert_eq!(
            status.merge_wait().as_deref(),
            Some(crate::pulls::POLICIES_PENDING_WAIT)
        );
        let found = azure
            .ci_not_started(7, &head, Duration::ZERO, wait)
            .await
            .unwrap()
            .expect("an expired build counts as running");
        assert_eq!(
            found.describe(),
            "CI didn't start on `aaaaaaa`: Azure Pipelines didn't run its build validation \
             `Build (CI)` (its last build's result expired)"
        );
        // One no build of was queued, only once the wait for CI to start is over.
        let found = azure
            .ci_not_started(7, &head, wait, wait)
            .await
            .unwrap()
            .unwrap();
        let said = found.describe();
        assert!(
            said.contains("`Build (CI)` (its last build's result expired)")
                && said.contains("`Build (lint)` (no build of it was queued in 10 minutes)")
                && !said.contains("docs"),
            "{said}"
        );

        // Queued again, by their evaluations, each has a build: CI started.
        let queued = azure.queue_builds(7, &found).await.unwrap();
        assert_eq!(
            queued,
            "queued the build validation `Build (CI)`, `Build (lint)` again"
        );
        let asked: Vec<(Value, Value)> = fake
            .lines("queued.jsonl")
            .into_iter()
            .map(|line| (line["id"].clone(), line["evaluationId"].clone()))
            .collect();
        assert_eq!(
            asked,
            [(json!("7"), json!("e-ci")), (json!("7"), json!("e-lint"))]
        );
        let status = azure.status(7).await.unwrap();
        assert!(status.ci_started);
        assert_eq!(status.ci(), Ci::Pending);
        assert!(
            azure
                .ci_not_started(7, &head, wait, wait)
                .await
                .unwrap()
                .is_none()
        );

        // One Azure DevOps couldn't queue is said at once too.
        fake.change(|state| state["policies"][2]["status"] = json!("broken"));
        let found = azure
            .ci_not_started(7, &head, Duration::ZERO, wait)
            .await
            .unwrap()
            .expect("a broken build counts as running");
        assert!(
            found
                .describe()
                .ends_with("`Build (docs)` (Azure DevOps couldn't queue its build)"),
            "{}",
            found.describe()
        );
    }

    /// Issue #1894: a merged Azure Repos pull request's evidence records the Azure Pipelines
    /// builds it passed, as a merged GitHub pull request's records its checks: each blocking
    /// build validation that applies is a required check named as the step's card names it,
    /// with its verdict on the merged head and how long its build took (`az pipelines build
    /// show`). A result that expired once the merge updated the target branch still passed;
    /// a build of an earlier merge didn't run on the head, and isn't read. Optional and not
    /// applicable build validations, and other policies, aren't checks. Without Azure DevOps
    /// confirming the pull request merged from the step's branch, or a build having built its
    /// merged head, nothing is recorded.
    #[tokio::test]
    async fn a_merged_azure_pull_requests_evidence_records_the_azure_pipelines_builds_it_passed() {
        let head = "a".repeat(40);
        let mut merged = active_pull_request(&head);
        merged["status"] = json!("completed");
        let mut optional = build("nightly", "e-nightly", "rejected", json!({ "buildId": 3 }));
        optional["configuration"]["isBlocking"] = json!(false);
        let shown = |result: &str, finish: &str, sha: &str| {
            json!({ "show": {
                "status": "completed",
                "result": result,
                "startTime": "2026-12-08T10:00:00.1234567Z",
                "finishTime": finish,
                "sourceBranch": "refs/pull/7/merge",
                "triggerInfo": { "pr.number": "7", "pr.sourceSha": sha },
            }})
        };
        let fake = FakeAz::new(json!({
            "user": USER,
            "prs": [merged],
            "policies": [
                policy("Required reviewers", None, true, "approved"),
                build("CI", "e-ci", "approved", json!({ "buildId": 40, "isExpired": true })),
                build("lint", "e-lint", "rejected", json!({ "buildId": 41 })),
                build("e2e", "e-e2e", "approved", json!({ "buildId": 39, "buildIsNotCurrent": true })),
                optional,
                build("docs", "e-docs", "notApplicable", json!({})),
            ],
            "pipelines": {
                "40": shown("succeeded", "2026-12-08T10:07:30.6234567Z", &head),
                "41": shown("failed", "2026-12-08T10:01:00.1234567Z", &head),
            },
        }));
        let azure = fake.repos();
        let check = |name: &str, result: &str, millis: Option<u64>| PullRequestCheck {
            name: name.into(),
            required: true,
            result: result.into(),
            millis,
        };

        let found = azure.merged_builds(7, "p2p/boss/1").await.unwrap();
        assert_eq!(
            found,
            MergedPullRequest {
                number: 7,
                head: head.clone(),
                checks: vec![
                    check("Build (CI)", "SUCCESS", Some(450_500)),
                    check("Build (lint)", "FAILURE", Some(60_000)),
                    check("Build (e2e)", "EXPECTED", None),
                ],
            }
        );
        assert!(!found.has_passing_checks());
        let shown_ids: Vec<Value> = fake
            .lines("calls.jsonl")
            .into_iter()
            .filter_map(|call| {
                let args = call["args"].as_array()?;
                let show = [json!("pipelines"), json!("build"), json!("show")];
                (args.get(..3)? == show).then(|| args[3].clone())
            })
            .collect();
        assert_eq!(shown_ids, [json!("--id=40"), json!("--id=41")]);

        // Once every build validation passed on the merged head, its checks passed.
        fake.change(|state| {
            state["policies"][2]["status"] = json!("approved");
            state["policies"][3]["context"]["buildIsNotCurrent"] = json!(false);
            state["pipelines"]["39"] = shown("succeeded", "2026-12-08T10:00:01.1234567Z", &head);
        });
        let found = azure.merged_builds(7, "p2p/boss/1").await.unwrap();
        assert!(found.has_passing_checks(), "{found:?}");
        assert_eq!(found.checks[2], check("Build (e2e)", "SUCCESS", Some(1000)));

        // A build of another head isn't this one's.
        fake.change(|state| {
            state["pipelines"]["40"]["show"]["triggerInfo"]["pr.sourceSha"] = json!("c".repeat(40));
        });
        let error = azure.merged_builds(7, "p2p/boss/1").await.unwrap_err();
        assert!(
            format!("{error:#}").contains(
                "Azure Pipelines didn't confirm that build 40 of `Build (CI)` built the pull \
                 request's merged head"
            ),
            "{error:#}"
        );
        // Not merged, or from another branch: no evidence.
        for (field, value) in [
            ("status", json!("active")),
            ("sourceRefName", json!("refs/heads/other")),
        ] {
            fake.change(|state| {
                state["prs"][0] = active_pull_request(&head);
                state["prs"][0]["status"] = json!("completed");
                state["prs"][0][field] = value;
            });
            let error = azure.merged_builds(7, "p2p/boss/1").await.unwrap_err();
            assert!(
                format!("{error:#}").contains("didn't confirm a merged pull request"),
                "{error:#}"
            );
        }
    }

    /// A record of an Azure Pipelines build's timeline.
    fn record(kind: &str, name: &str, result: &str, log: Option<u64>, start: &str) -> Value {
        json!({
            "type": kind,
            "name": name,
            "result": result,
            "state": "completed",
            "startTime": start,
            "log": log.map(|id| json!({ "id": id })),
        })
    }

    /// The fix for the step's CI on Azure Repos: a failed Azure Pipelines build's log, the logs
    /// of its failed tasks, goes to the CI-fix round through the pull requests' seam as a
    /// GitHub Actions job's failed steps do. The round's failed check carries the build the
    /// failed build validation names; its timeline (`az devops invoke`, as az pipelines has no
    /// command for it) lists the failed tasks, in the order they ran, and each one's log lines
    /// follow its name, redacted. A task that passed, and the job and stage around a failed
    /// task, add nothing; a build whose job failed without a failed task gives the job's log.
    /// The round saves that whole log, redacted, in its checkout (#1657), and its prompt names
    /// the Azure Pipelines build, with that log and the file it saved, and says that `az` and
    /// Azure DevOps credentials aren't available to the model.
    #[tokio::test]
    async fn a_failed_azure_pipelines_builds_failed_task_logs_feed_its_ci_fix_round() {
        let head = "a".repeat(40);
        let token = format!("github_pat_{}", "x".repeat(40));
        let fake = FakeAz::new(json!({
            "user": USER,
            "prs": [active_pull_request(&head)],
            "policies": [
                build("lint", "e-lint", "approved", json!({ "buildId": 40 })),
                build("CI", "e-ci", "rejected", json!({ "buildId": 41 })),
            ],
            "pipelines": {
                "41": {
                    "timeline": [
                        record("Stage", "Build", "failed", Some(1), "2026-12-08T10:00:00Z"),
                        record("Job", "Linux", "failed", Some(2), "2026-12-08T10:00:01Z"),
                        record("Task", "Clippy", "failed", Some(6), "2026-12-08T10:03:00Z"),
                        record("Task", "Checkout", "succeeded", Some(3), "2026-12-08T10:00:02Z"),
                        record("Task", "cargo test", "failed", Some(5), "2026-12-08T10:01:00Z"),
                        record("Task", "Publish", "failed", None, "2026-12-08T10:04:00Z"),
                    ],
                    "logs": {
                        "1": ["the stage's log"],
                        "2": ["the job's log"],
                        "3": ["Cloning the repository"],
                        "5": [
                            "2026-12-08T10:01:30Z test tests::adds ... FAILED",
                            format!("2026-12-08T10:01:31Z pushing with {token}"),
                            "##[error]Bash exited with code '101'.",
                        ],
                        "6": ["##[error]Clippy exited with code '1'."],
                    },
                },
                "42": {
                    "timeline": [
                        record("Job", "Linux", "failed", Some(2), "2026-12-08T11:00:00Z"),
                    ],
                    "logs": { "2": ["##[error]The job running on agent Hosted Agent ran longer \
                                     than the maximum time of 60 minutes."] },
                },
            },
        }));
        let azure = fake.repos();

        let check = azure.failed_build(7).await.unwrap().expect("CI failed");
        assert_eq!(check.name, "Build (CI)");
        assert_eq!(check.build, NonZeroU64::new(41));
        let log = azure.build_log(&check).await.unwrap();
        assert_eq!(log.source, "read the failed build's log");
        assert_eq!(log.holds, "Log (all 4 lines)");
        assert_eq!(
            log.text,
            "cargo test\t2026-12-08T10:01:30Z test tests::adds ... FAILED\n\
             cargo test\t2026-12-08T10:01:31Z pushing with [REDACTED:github-token]\n\
             cargo test\t##[error]Bash exited with code '101'.\n\
             Clippy\t##[error]Clippy exited with code '1'.\n"
        );
        let asked: Vec<Value> = fake
            .lines("invoked.jsonl")
            .into_iter()
            .map(|call| {
                json!([
                    call["area"],
                    call["resource"],
                    call["route"]["buildId"],
                    call["route"]["logId"]
                ])
            })
            .collect();
        assert_eq!(
            asked,
            [
                json!(["build", "timeline", "41", null]),
                json!(["build", "logs", "41", "5"]),
                json!(["build", "logs", "41", "6"]),
            ]
        );
        let checkout = tempfile::tempdir().unwrap();
        let saved = log.save(checkout.path(), &check.name).await.unwrap();
        let path = ".proofkin-tmp/ci/Build-CI.log";
        let file = crate::pulls::ci::SavedFile {
            path: path.to_owned(),
            lines: 4,
            artifact: None,
        };
        assert_eq!(saved, [file]);
        let whole = std::fs::read_to_string(checkout.path().join(path)).unwrap();
        assert_eq!(whole, log.text);
        let prompt = check.prompt(&log, &saved, "");
        assert!(
            prompt.contains("source=\"Azure Pipelines failed build\"")
                && prompt.contains(&format!(
                    "Failed build: Build (CI)\nSaved: `{path}`, the build's whole log, redacted \
                     (4 lines)\n\nLog (all 4 lines):\n"
                ))
                && prompt.contains("test tests::adds ... FAILED")
                && prompt.contains("`az` and Azure DevOps credentials aren't available to you")
                && !prompt.contains("GitHub"),
            "{prompt}"
        );

        // A job that failed without a failed task, such as one that timed out, gives its log.
        let timed_out = FailedCheck::azure_build("Build (CI)".into(), NonZeroU64::new(42));
        let log = azure.build_log(&timed_out).await.unwrap();
        assert!(
            log.text
                .starts_with("Linux\t##[error]The job running on agent Hosted Agent ran longer"),
            "{}",
            log.text
        );
        // Without a build to read, there is no log to give the round.
        let unnamed = FailedCheck::azure_build("Build (CI)".into(), None);
        let error = azure.build_log(&unnamed).await.unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "Azure DevOps didn't say which build of `Build (CI)` failed"
        );
    }
}
