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
//! Connect a repository's CI stage names the pipelines that build it ([`pipelines`]) and, on a
//! default branch without a build validation, adds a starter pipeline and its build validation
//! once the owner agrees and the account may ([`add_starter_pipeline`]).
//!
//! The boss's fallbacks go through it as on GitHub (#1894), with the account its owner
//! connected the repository to. When the folder's agent doesn't bring a queued pull request up
//! to date, Azure DevOps makes the merge commit of its head and its base branch's tip (its
//! merges API, a preview) and the boss moves the branch to it, from the ready head only (its
//! refs API). It follows and merges a pull request whose folder's agent is gone by its branch
//! policies and build validations, as the step does, once its head still contains the signed
//! work (as Azure DevOps' commit diff compares them). It reviews the threads a round declined
//! with the pull request's diff, which Azure DevOps doesn't give whole: the files its commit
//! diff names, each one's text before and after (its items API), compared by git.
//!
//! The merge queue's batches go through it too (#1894), as on GitHub (#1174): the boss builds a
//! batch branch with Azure DevOps' merge commits and runs the base branch's required build
//! validations on it (`batches.rs`).

use std::fmt::Write as _;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::Profile;
use crate::github::{
    BatchBuild, BranchUpdate, CloneUpdate, GithubCredentials, LabeledChecks, MergeRefusal,
    PlanMergeCheck, PullState, Repo, ReviewPull, TaskBase, UnattendedPull, UnattendedSeen,
};
use crate::plan::NamedWorkItem;
use crate::protocol::{MergeRule, ReadyPullRequest};
use crate::pulls::approval_need::{ApprovalFacts, ApprovalNeed, ApprovalPerson};
use crate::pulls::body::{Current, HeadChecks, Host, Update};
use crate::pulls::ci::{CheckLimits, LOG_TRIES};
use crate::pulls::merge_rules::{AzureMerge, CheckState, HeadCheck, MergeRules, UnmetPolicy};
use crate::pulls::retry::PullRef;
use crate::pulls::reviews::{
    DECLINED_STATUS, DeclineAnswer, DeclineDecision, HostComment, HostThread,
};
use crate::pulls::{
    Asked, BatchCi, ChecksVerdict, ChecksWait, CiLog, CommitStatus, Conflict, FailedCheck,
    MergeHost, MergedPullRequest, Opened, PullBase, PullHead, PullRequestAsk, PullRequestCheck,
    ReviewThreads, Status,
};
use crate::repo_account::{AzureRepo, Cli, OsCredentialStore, RepoAccount, RepoAccounts};

mod batches;

/// The Azure DevOps REST API version of the calls through `az devops invoke`.
const API_VERSION: &str = "7.1";

/// The version of Azure DevOps' pull request labels API (a pull request's tags), still in
/// preview.
const LABELS_API_VERSION: &str = "7.1-preview.1";

/// The API version of a call through `az devops invoke` that Azure DevOps offers only as a
/// preview: making a merge commit (its merges API).
const PREVIEW_VERSION: &str = "7.1-preview";

/// The most of a pull request's description Azure DevOps keeps.
const MAX_DESCRIPTION: usize = 4000;

/// How long one az call may take.
const AZ_TIMEOUT: Duration = Duration::from_secs(120);

/// How long the boss waits for Azure DevOps to complete a merge it asked for: a pull
/// request's, or the merge of its base branch into its branch.
const MERGE_WAIT: Duration = Duration::from_secs(60);

/// The most changed files of a pull request whose text the boss reads for its diff (see
/// [`AzureRepos::pull_request_diff`]): two az calls each.
const DIFF_FILES: usize = 100;

/// How many changed files Azure DevOps' commit diff lists a page at a time as the boss reads
/// the files a ready pull request changes (see [`AzureRepos::pull_request_paths`]).
const PATHS_PAGE: usize = 100;

/// The most pages of changed files the boss reads of a ready pull request: 3,000 files, as
/// many as GitHub lists.
const PATHS_PAGES: usize = 30;

/// The merge state of an active pull request Azure DevOps could merge but whose blocking
/// branch policies haven't all passed yet (see [`Status::merge_wait`]).
pub(crate) const POLICIES_PENDING: &str = "AZURE_POLICIES_PENDING";

/// The merge state of an active pull request a blocking branch policy rejected.
pub(crate) const POLICY_REJECTED: &str = "AZURE_POLICY_REJECTED";

/// The type of Azure DevOps' build validation policy.
const BUILD_POLICY: &str = "0609b952-1397-4640-95ec-e00a01b2c241";

/// The type of Azure DevOps' work item linking policy (Check for linked work items).
const WORK_ITEM_LINKING_POLICY: &str = "40e92b44-2fe1-4dd6-b3d8-74a9c21d0c6e";

/// The type of Azure DevOps' minimum number of reviewers policy.
const MINIMUM_REVIEWERS_POLICY: &str = "fa4e907d-c16b-4a4c-9dfa-4906e5d171dd";

/// The type of Azure DevOps' required reviewers policy.
const REQUIRED_REVIEWERS_POLICY: &str = "fd2167ab-b0be-447a-8ec8-39368250530e";

/// The type of Azure DevOps' comment requirements policy (Check for comment resolution).
const COMMENTS_POLICY: &str = "c6a1889d-b943-4856-b76f-9e46bb6b0df2";

/// The type of Azure DevOps' status policy, which another service's status check meets.
const STATUS_POLICY: &str = "cbdc66da-9728-4af8-aada-9a5a32e4a226";

/// The type of Azure DevOps' merge strategy policy (Limit merge types).
const MERGE_STRATEGY_POLICY: &str = "fa4e907d-c16b-4a4c-9dfa-4916e5d171ab";

/// The kinds of Azure DevOps branch policy the boss tells apart (#2496).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PolicyKind {
    Build,
    MinimumReviewers,
    RequiredReviewers,
    Comments,
    WorkItems,
    Status,
    MergeStrategy,
    Other,
}

/// The kind of a branch policy's configuration, by its type's ID or name.
pub(crate) fn policy_kind(config: &Value) -> PolicyKind {
    let id = config["type"]["id"].as_str().unwrap_or_default();
    let name = config["type"]["displayName"].as_str().unwrap_or_default();
    let is = |kind: &str, named: &str| id.eq_ignore_ascii_case(kind) || name == named;
    if is_build_policy(config) {
        PolicyKind::Build
    } else if is(MINIMUM_REVIEWERS_POLICY, "Minimum number of reviewers") {
        PolicyKind::MinimumReviewers
    } else if is(REQUIRED_REVIEWERS_POLICY, "Required reviewers") {
        PolicyKind::RequiredReviewers
    } else if is(COMMENTS_POLICY, "Comment requirements") {
        PolicyKind::Comments
    } else if is(WORK_ITEM_LINKING_POLICY, "Work item linking") {
        PolicyKind::WorkItems
    } else if is(STATUS_POLICY, "Status") {
        PolicyKind::Status
    } else if is(MERGE_STRATEGY_POLICY, "Require a merge strategy") {
        PolicyKind::MergeStrategy
    } else {
        PolicyKind::Other
    }
}

/// The commit Azure DevOps' refs API names for a branch that isn't there: updated from it, a
/// branch is made, and updated to it, deleted.
const NO_COMMIT: &str = "0000000000000000000000000000000000000000";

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

/// What Azure DevOps' refs API did with an update of a branch (see
/// [`AzureRepos::update_branch_ref`]).
#[derive(Debug, PartialEq, Eq)]
enum RefUpdate {
    Done,
    /// The branch wasn't at the commit it was updated from: someone changed it meanwhile.
    Stale,
    /// It refused, saying this.
    Refused(String),
}

/// A linked repository on Azure Repos, with the account its owner connected it to.
pub struct AzureRepos {
    repo: Repo,
    azure: AzureRepo,
    account: RepoAccount,
    token: String,
    cli: Cli,
}

/// A call of Azure DevOps' REST API through `az devops invoke` (see [`AzureRepos::call`]).
struct Rest<'a> {
    area: &'a str,
    resource: &'a str,
    /// Its route's parameters but the project, which every call names.
    route: Vec<(&'a str, String)>,
    /// Its query's parameters, each `name=value`: az reads the value of `name=@<file>` from
    /// the file, as Proofkin passes what it didn't write itself, such as a file's path.
    query: Vec<String>,
    method: &'a str,
    body: Option<&'a Value>,
    /// The API version: [`API_VERSION`], or [`PREVIEW_VERSION`] or [`LABELS_API_VERSION`]
    /// for a call Azure DevOps offers only as a preview.
    version: &'a str,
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
            token: self.token.clone().into(),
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
        self.call(Rest {
            area,
            resource,
            route: route.to_vec(),
            query: Vec::new(),
            method,
            body,
            version: API_VERSION,
        })
        .await
    }

    /// Calls Azure DevOps' REST API as `rest` says (`az devops invoke`), its body in a file.
    async fn call(&self, rest: Rest<'_>) -> Result<Value> {
        call_rest(&self.cli, &self.azure, &self.account, &self.token, rest).await
    }

    /// Calls Azure DevOps' Git REST API on `resource` at `route` (the project and repository
    /// are added), with `query` parameters.
    async fn git_query(
        &self,
        resource: &str,
        route: &[(&str, String)],
        query: Vec<String>,
    ) -> Result<Value> {
        let mut route = route.to_vec();
        route.insert(0, ("repositoryId", self.azure.repository.clone()));
        self.call(Rest {
            area: "git",
            resource,
            route,
            query,
            method: "GET",
            body: None,
            version: API_VERSION,
        })
        .await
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
        self.checked(number, pr)
    }

    /// Fills in `head` in Proofkin's part of the description of pull request `number` (#4643),
    /// read just before: Azure DevOps takes only a whole description. A write isn't tried
    /// again, as a person may have edited the description meanwhile.
    pub async fn update_description(&self, number: u64, head: &HeadChecks) -> Result<Update> {
        let id = format!("--id={number}");
        // On Windows az can leave out characters its output's code page doesn't have, with no
        // error: it counts them too, so that a description it didn't give whole isn't written.
        let shown = self
            .az(&[
                "repos",
                "pr",
                "show",
                &id,
                &self.organization(),
                "--query={pr: @, length: length(not_null(description, ''))}",
                "--output",
                "json",
            ])
            .await?;
        let pr = self.checked(number, shown["pr"].clone())?;
        if state_of(&pr) != Some("OPEN") {
            return Ok(Update::Same);
        }
        let text = pr["description"].as_str().unwrap_or_default();
        anyhow::ensure!(
            shown["length"].as_u64() == Some(text.chars().count() as u64),
            "the Azure CLI didn't give the whole description"
        );
        let update = described(text).update(head);
        if let Update::To(description) = &update {
            let route = [("pullRequestId", number.to_string())];
            let body = json!({ "description": description });
            self.invoke("pullRequests", &route, "PATCH", Some(&body))
                .await?;
        }
        Ok(update)
    }

    /// `pr` as Azure DevOps reported it, once it is pull request `number` of this repository.
    fn checked(&self, number: u64, pr: Value) -> Result<Value> {
        if pr["pullRequestId"].as_u64() != Some(number) {
            bail!(
                "Azure DevOps has no pull request {number} in {}",
                self.repo.slug
            );
        }
        if let Err(why) = self.azure.holds_pull_request(&pr) {
            bail!("pull request {number} isn't in {}: {why}", self.repo.slug);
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
            description_note: None,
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
        let host = crate::pulls::body::Host::AzureRepos;
        let mut opening = crate::pulls::body::opening(host, &self.repo, ask, asked, &git).await;
        let body = opening.describe(body, host);
        opening.keep_note(&git, &self.repo, ask).await;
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
        opened.description_note = opening.note;
        Ok(opened)
    }

    /// State and mergeability of pull request `number`. Its blocking build validations are its
    /// checks: CI started once each has a build on the head, and they pass once each passed.
    /// An active pull request Azure DevOps could merge waits while its blocking branch
    /// policies, build validations among them, haven't all passed, and its status names what
    /// each of those still needs (#2496, see [`Status::policies_unmet`]).
    pub async fn status(&self, number: u64) -> Result<Status> {
        let pr = self.show(number).await?;
        let status = status_of(&pr, number);
        if status.state != "OPEN" {
            return Ok(status);
        }
        let evaluations = self.evaluations(number).await?;
        let builds = builds_of(&evaluations)?;
        let mut status = with_builds(status, &builds);
        status.work_item_linking_unapproved = linking_unapproved(&evaluations);
        status.approved = approved(&evaluations, &pr);
        if status.merge_state.as_deref() != Some("CLEAN") {
            return Ok(status);
        }
        let mut status = held_by(status, &policies_of(&evaluations)?, &builds);
        if status.merge_state.as_deref() != Some("CLEAN") {
            status.policies_unmet = unmet_policies(&evaluations, &pr);
            status.approval = approval_need(&evaluations, &pr).map(Box::new);
        } else {
            status.base_commit = Some(self.live_base(&pr).await?.commit);
        }
        Ok(status)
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

    /// The merge rules of branch `branch`: its blocking branch policies (#2496, see
    /// [`crate::pulls::merge_rules::azure`]), or why they couldn't be read.
    pub async fn merge_rules(&self, branch: &str) -> MergeRules {
        let configs = policies_of_branch(
            &self.cli,
            &self.azure,
            &self.account,
            &self.token,
            Some(branch),
        )
        .await
        .map(|(_, configs)| configs);
        crate::pulls::merge_rules::azure(branch, configs)
    }

    /// What a message that asks for an approval of pull request `number` says of it (#4783):
    /// its title, and who pushed last, whose own approval may not count.
    pub async fn approval_facts(&self, number: u64) -> Result<ApprovalFacts> {
        let pr = self.show(number).await?;
        let route = [("pullRequestId", number.to_string())];
        let reply = self
            .git_query("pullRequestIterations", &route, Vec::new())
            .await?;
        let last = reply["value"]
            .as_array()
            .into_iter()
            .flatten()
            .max_by_key(|iteration| iteration["id"].as_u64())
            .context("Azure DevOps didn't list the pull request's pushes")?;
        let pusher = last["push"]["pushedBy"]["uniqueName"]
            .as_str()
            .or(last["author"]["uniqueName"].as_str())
            .context("Azure DevOps didn't say who pushed to the pull request last")?;
        Ok(ApprovalFacts {
            title: pr["title"].as_str().map(str::to_owned),
            pusher: Some(pusher.to_owned()),
            ..ApprovalFacts::default()
        })
    }

    /// The messages of pull request `number`'s commits, oldest first, each whole: Azure DevOps
    /// cuts a long one in its list, so that one is read on its own.
    async fn commit_messages(&self, number: u64) -> Result<Vec<String>> {
        let route = [("pullRequestId", number.to_string())];
        let reply = self
            .git_query("pullRequestCommits", &route, vec!["$top=1000".to_owned()])
            .await?;
        let commits = reply["value"]
            .as_array()
            .context("Azure DevOps didn't list the pull request's commits")?;
        let mut messages = Vec::new();
        // Azure DevOps lists them newest first.
        for commit in commits.iter().rev() {
            let message = if commit["commentTruncated"].as_bool() == Some(true) {
                let id = commit["commitId"]
                    .as_str()
                    .filter(|id| id.bytes().all(|c| c.is_ascii_hexdigit()) && !id.is_empty())
                    .context("Azure DevOps didn't identify a commit of the pull request")?;
                let whole = self
                    .invoke("commits", &[("commitId", id.to_owned())], "GET", None)
                    .await?;
                whole["comment"].as_str().map(str::to_owned)
            } else {
                commit["comment"].as_str().map(str::to_owned)
            };
            messages.push(message.context("Azure DevOps didn't give a commit's message")?);
        }
        Ok(messages)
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
        let build = self
            .pipelines_build(id)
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

    /// Azure Pipelines build `id`, as `az pipelines build show` shows it.
    async fn pipelines_build(&self, id: NonZeroU64) -> Result<Value> {
        let id = format!("--id={id}");
        self.az(&[
            "pipelines",
            "build",
            "show",
            &id,
            &self.organization(),
            &self.project(),
            "--output",
            "json",
        ])
        .await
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
            let body = json!({ "name": label });
            let tagged = self
                .call(Rest {
                    area: "git",
                    resource: "pullRequestLabels",
                    route: route.to_vec(),
                    query: Vec::new(),
                    method: "POST",
                    body: Some(&body),
                    version: LABELS_API_VERSION,
                })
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
            let comments = written_comments(id, thread);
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
                url: Some(format!(
                    "{}?discussionId={id}",
                    self.azure.pull_request_url(number)
                )),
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

    /// Replies to review thread `thread` (`<number>:<thread>`, see [`Self::review_threads`]),
    /// as Proofkin's own reply.
    pub async fn reply_to_review(&self, thread: &str, body: &str) -> Result<()> {
        self.post_reply(thread, &crate::pulls::reviews::reply_body(body))
            .await
            .map(drop)
    }

    /// Adds comment `content` to review thread `thread`, as it is: the comment, as Azure
    /// DevOps answers.
    async fn post_reply(&self, thread: &str, content: &str) -> Result<Value> {
        let body = json!({ "parentCommentId": 1, "content": content, "commentType": "text" });
        self.invoke(
            "pullRequestThreadComments",
            &thread_route(thread)?,
            "POST",
            Some(&body),
        )
        .await
    }

    /// Answers the declined review thread the boss's `answer` is for (#1894), as on GitHub
    /// (see [`crate::pulls::reviews::reply_to_decline`]): a decline it upholds gets its reply
    /// as Proofkin's own and is resolved; one to redo gets its reply as a reviewer's comment,
    /// which the step's next round acts on, and stays active.
    pub(crate) async fn reply_to_decline(&self, answer: &DeclineAnswer) -> Result<()> {
        let body = crate::pulls::reviews::decline_reply(answer);
        match answer.decision {
            DeclineDecision::Uphold => {
                self.reply_to_review(&answer.thread_id, &body).await?;
                self.resolve_review(&answer.thread_id).await
            }
            DeclineDecision::Redo => self.post_reply(&answer.thread_id, &body).await.map(drop),
        }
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

    /// `lastMergeTargetCommit` identifies the build's base, which can lag the target branch.
    /// Read the branch itself for the diff an owner approves and the boss may merge.
    async fn live_base(&self, pr: &Value) -> Result<PullBase> {
        let branch = branch_of(&pr["targetRefName"])
            .filter(|branch| !branch.is_empty())
            .context("Azure DevOps didn't report the pull request's base branch")?;
        let commit = self.branch_head(branch).await?;
        if !full_commit(&commit) {
            bail!("Azure DevOps didn't identify the pull request's base commit");
        }
        Ok(PullBase {
            branch: branch.to_owned(),
            commit,
        })
    }

    /// The commit branch `branch` of the repository is at now.
    async fn branch_head(&self, branch: &str) -> Result<String> {
        self.branch_tip(branch)
            .await?
            .with_context(|| format!("Azure DevOps has no branch {branch} in {}", self.repo.slug))
    }

    /// The commit branch `branch` of the repository is at now, if it has that branch
    /// (`az repos ref list`, which lists the branches whose names start with the one asked for).
    async fn branch_tip(&self, branch: &str) -> Result<Option<String>> {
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
        let refs = refs
            .as_array()
            .context("az repos ref list didn't answer a list")?;
        let name = format!("refs/heads/{branch}");
        Ok(refs
            .iter()
            .find(|r| r["name"].as_str() == Some(name.as_str()))
            .and_then(|r| r["objectId"].as_str())
            .map(str::to_owned))
    }

    /// Fails unless `ready` names a pull request of this repository, at a full head commit ID.
    fn ready_here(&self, ready: &ReadyPullRequest) -> Result<()> {
        let url = self.azure.pull_request_url(ready.number);
        if ready.number == 0 || !ready.url.eq_ignore_ascii_case(&url) {
            bail!("the ready pull request isn't in the folder's linked repository");
        }
        if !full_commit(&ready.head) {
            bail!("the folder's agent didn't report a full head commit ID");
        }
        Ok(())
    }

    /// Merges the base branch into the branch of the queued pull request `ready` names, as the
    /// boss, with a merge commit as the step's agent would make, and only while its head is
    /// still the ready head (#1164, #1894), as GitHub's update-branch API does: Azure DevOps
    /// makes the merge commit of the head and the base branch's current commit (its merges
    /// API, through `az devops invoke`), and the boss moves the branch to it from the ready
    /// head (its refs API), which Azure DevOps refuses once the branch moved. Its build
    /// validations then run on the merge, as after the step's own push. A merge that conflicts
    /// is left to the step's conflict round; any other refusal fails with what Azure DevOps
    /// said.
    pub(crate) async fn update_pull_branch(
        &self,
        ready: &ReadyPullRequest,
    ) -> Result<BranchUpdate> {
        self.ready_here(ready)?;
        let pr = self.show(ready.number).await?;
        if state_of(&pr) != Some("OPEN") {
            bail!("Azure DevOps didn't report the pull request as active");
        }
        if source_commit(&pr) != Some(ready.head.as_str()) {
            return Ok(BranchUpdate::HeadMoved);
        }
        let branch = branch_of(&pr["sourceRefName"])
            .filter(|_| pr["forkSource"].is_null())
            .context("the pull request isn't from a branch of the repository")?;
        let base = branch_of(&pr["targetRefName"])
            .context("Azure DevOps didn't report the pull request's base branch")?;
        let base_head = self.branch_head(base).await?;
        let comment = format!("Merge {base} into {branch}");
        let Some(merge) = self
            .merge_commits([&ready.head, &base_head], &comment)
            .await?
        else {
            return Ok(BranchUpdate::Conflict);
        };
        match self.update_branch_ref(branch, &ready.head, &merge).await? {
            RefUpdate::Done => Ok(BranchUpdate::Updated),
            RefUpdate::Stale => Ok(BranchUpdate::HeadMoved),
            RefUpdate::Refused(said) => {
                bail!("Azure DevOps didn't move {branch} to the merge: {said}")
            }
        }
    }

    /// The merge commit Azure DevOps makes of `parents`, the first and then the second, with
    /// message `comment`, as the account (its merges API, a preview, through
    /// `az devops invoke`): none when they conflict.
    async fn merge_commits(&self, parents: [&str; 2], comment: &str) -> Result<Option<String>> {
        let asked = json!({ "parents": parents, "comment": comment });
        let started = self
            .call(self.merges(Vec::new(), "POST", Some(&asked)))
            .await?;
        self.merge_commit(started).await
    }

    /// Updates branch `branch` from commit `from` to commit `to` (its refs API, through
    /// `az devops invoke`), which Azure DevOps does only while the branch is at `from`: from
    /// [`NO_COMMIT`] it makes the branch, and to it, it deletes it.
    async fn update_branch_ref(&self, branch: &str, from: &str, to: &str) -> Result<RefUpdate> {
        let update = json!([{
            "name": format!("refs/heads/{branch}"),
            "oldObjectId": from,
            "newObjectId": to,
        }]);
        let answer = self.invoke("refs", &[], "POST", Some(&update)).await?;
        let result = &answer["value"][0];
        Ok(
            match (result["success"].as_bool(), result["updateStatus"].as_str()) {
                (Some(true), _) => RefUpdate::Done,
                (_, Some("staleOldObjectId")) => RefUpdate::Stale,
                (_, status) => RefUpdate::Refused(plain(
                    result["customMessage"]
                        .as_str()
                        .or(status)
                        .unwrap_or("it didn't say why"),
                )),
            },
        )
    }

    /// A call of Azure DevOps' merges API on this repository: at `route` past the repository's.
    fn merges<'a>(
        &self,
        mut route: Vec<(&'a str, String)>,
        method: &'a str,
        body: Option<&'a Value>,
    ) -> Rest<'a> {
        route.insert(0, ("repositoryNameOrId", self.azure.repository.clone()));
        Rest {
            area: "git",
            resource: "merges",
            route,
            query: Vec::new(),
            method,
            body,
            version: PREVIEW_VERSION,
        }
    }

    /// The commit the merge Azure DevOps `started` made, once it made it: none when the merge
    /// conflicts. It asks again while the merge is queued or in progress, for up to
    /// [`MERGE_WAIT`].
    async fn merge_commit(&self, started: Value) -> Result<Option<String>> {
        let id = started["mergeOperationId"]
            .as_u64()
            .context("Azure DevOps didn't number the merge it started")?;
        let deadline = tokio::time::Instant::now() + MERGE_WAIT;
        let mut merge = started;
        loop {
            match merge["status"].as_str() {
                Some("completed") => {
                    return merge["detailedStatus"]["mergeCommitId"]
                        .as_str()
                        .filter(|commit| full_commit(commit))
                        .map(|commit| Some(commit.to_owned()))
                        .context("Azure DevOps didn't name the merge commit it made");
                }
                Some("failed") => {
                    let said = merge["detailedStatus"]["failureMessage"]
                        .as_str()
                        .unwrap_or("it didn't say why");
                    if said.to_ascii_lowercase().contains("conflict") {
                        return Ok(None);
                    }
                    bail!("Azure DevOps couldn't merge: {}", plain(said));
                }
                Some("abandoned") => bail!("Azure DevOps abandoned the merge"),
                _ => {}
            }
            if tokio::time::Instant::now() >= deadline {
                bail!("Azure DevOps didn't make the merge commit in 60 seconds");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            let route = vec![("mergeOperationId", id.to_string())];
            merge = self.call(self.merges(route, "GET", None)).await?;
        }
    }

    /// Reads pull request `pull`, from step branch `branch`, which the boss follows and merges
    /// itself, its folder's agent gone (#1894), as
    /// [`GithubCredentials::check_unattended_pull`] reads one on GitHub: ready to merge at its
    /// head once Azure DevOps can merge it, its blocking branch policies passed, each blocking
    /// build validation (its CI) passed on the head, no review thread is open, and the head
    /// still contains the `signed` work. It sets how CI stands on the head in `seen`. A build
    /// validation that didn't run on the head is said, as the step says it (#1367), but nothing
    /// queues it again: no peer follows the pull request. Without a build validation it has no
    /// CI, and no peer runs the folder's checks: it waits.
    pub(crate) async fn check_unattended_pull(
        &self,
        pull: &PullRef,
        branch: &str,
        signed: &str,
        seen: &mut UnattendedSeen,
    ) -> Result<UnattendedPull> {
        let url = self.azure.pull_request_url(pull.number);
        if pull.number == 0 || !pull.url.eq_ignore_ascii_case(&url) {
            bail!("the pull request isn't in the folder's linked repository");
        }
        let pr = self.show(pull.number).await?;
        if branch_of(&pr["sourceRefName"]) != Some(branch) || !pr["forkSource"].is_null() {
            bail!("the pull request isn't for this step's branch");
        }
        match state_of(&pr) {
            Some("MERGED") => return Ok(UnattendedPull::Merged),
            Some("CLOSED") => return Ok(UnattendedPull::Closed),
            Some("OPEN") => {}
            _ => bail!("Azure DevOps didn't report the pull request's state"),
        }
        let head = source_commit(&pr)
            .filter(|head| full_commit(head))
            .context("Azure DevOps didn't identify the pull request's head")?
            .to_owned();
        let base = self.live_base(&pr).await;
        let seen_base = base.as_ref().map(PullBase::clone);
        seen.open = Some((
            head.clone(),
            seen_base.map_err(|error| format!("{error:#}")),
        ));
        let evaluations = self.evaluations(pull.number).await?;
        let builds = builds_of(&evaluations)?;
        seen.ci = Some(with_builds(status_of(&pr, pull.number), &builds).ci());
        if pr["mergeStatus"].as_str() == Some("conflicts") {
            bail!("merge conflicts need to be resolved");
        }
        let failed: Vec<&str> = builds
            .iter()
            .filter(|build| build.state == BuildState::Failed)
            .map(|build| build.name.as_str())
            .collect();
        if !failed.is_empty() {
            bail!(
                "failed build validations need to be fixed: {}",
                failed.join(", ")
            );
        }
        let policies = policies_of(&evaluations)?;
        if let Policies::Rejected(names) = &policies {
            bail!(
                "Azure DevOps' branch policies rejected the pull request: {}",
                names.join(", ")
            );
        }
        // An open thread needs a person or worker even while a policy holds the pull request.
        if self.has_open_thread(pull.number).await? {
            bail!("an open review thread needs to be resolved");
        }
        if pr["isDraft"].as_bool() != Some(false) {
            bail!("Azure DevOps reports the pull request as a draft");
        }
        if builds
            .iter()
            .any(|build| matches!(build.state, BuildState::NotStarted { .. }))
        {
            if seen.bare.as_ref().is_none_or(|(at, _)| *at != head) {
                seen.bare = Some((head.clone(), std::time::Instant::now()));
            }
            let waited = seen
                .bare
                .as_ref()
                .map_or(Duration::ZERO, |(_, since)| since.elapsed());
            let stalled = stalled_builds(&builds, waited, crate::github::CI_START_WAIT);
            if !stalled.is_empty() {
                let found = crate::github::CiNotStarted {
                    head: head.clone(),
                    why: crate::github::NotStartedWhy::BuildValidation { builds: stalled },
                };
                return Ok(UnattendedPull::Waiting(format!(
                    "{}; no peer follows the pull request to queue it again: queue it in Azure \
                     DevOps",
                    found.describe()
                )));
            }
        }
        // A build of an earlier merge passes its policy, but not as CI here.
        let pending = match policies {
            Policies::Pending(names) => names,
            _ => builds
                .iter()
                .filter(|build| build.state != BuildState::Passed)
                .map(|build| build.name.clone())
                .collect(),
        };
        if !pending.is_empty() {
            return Ok(UnattendedPull::Waiting(format!(
                "waiting for {}: {}",
                crate::pulls::POLICIES_PENDING_WAIT,
                pending.join(", ")
            )));
        }
        match pr["mergeStatus"].as_str() {
            Some("succeeded") => {}
            Some(other @ ("rejectedByPolicy" | "failure")) => {
                bail!("Azure DevOps can't merge the pull request ({other})")
            }
            _ => {
                return Ok(UnattendedPull::Waiting(
                    "waiting for Azure DevOps to report mergeability".into(),
                ));
            }
        }
        if builds.is_empty() {
            return Ok(UnattendedPull::Waiting(
                "waiting for CI to start: no Azure Pipelines build validation applies to it".into(),
            ));
        }
        self.require_ancestry(signed, &head).await?;
        let base = base?;
        Ok(UnattendedPull::Ready {
            id: pull.number.to_string(),
            ready: ReadyPullRequest {
                number: pull.number,
                url,
                head,
                base: base.branch,
                base_commit: base.commit,
                without_ci: None,
            },
        })
    }

    /// Fails unless `head` contains the `signed` work, as Azure DevOps compares the two: their
    /// common commit is the signed one.
    async fn require_ancestry(&self, signed: &str, head: &str) -> Result<()> {
        if !full_commit(signed) || !full_commit(head) {
            bail!("the signed work or the pull request's head isn't a full commit ID");
        }
        if head == signed {
            return Ok(());
        }
        let compared = self
            .commit_diffs(signed, head)
            .await
            .context("Azure DevOps couldn't compare the signed work to the pull request's head")?;
        if compared["commonCommit"].as_str() != Some(signed) {
            bail!("the branch no longer contains the signed work");
        }
        Ok(())
    }

    /// What commit `target` changes since its common commit with commit `base`, as Azure
    /// DevOps' commit diff says it (`diffs/commits`): that common commit, and the changes.
    async fn commit_diffs(&self, base: &str, target: &str) -> Result<Value> {
        self.git_query("diffs", &[], diffs_query(base, target))
            .await
    }

    /// [`Self::commit_diffs`], a page of up to [`PATHS_PAGE`] changes: those after the first
    /// `skip`.
    async fn commit_diffs_page(&self, base: &str, target: &str, skip: usize) -> Result<Value> {
        let mut query = diffs_query(base, target);
        query.extend([format!("$top={PATHS_PAGE}"), format!("$skip={skip}")]);
        self.git_query("diffs", &[], query).await
    }

    /// The paths pull request `ready` changes at its ready head, a renamed file's old path too
    /// (#2300), as [`GithubCredentials::plan_pull_paths`] reads them on GitHub: what Azure
    /// DevOps' commit diff lists of the head since its common commit with the current target
    /// commit, a page at a time, while it reports the pull request active at that
    /// head. Only when it lists them all, up to [`PATHS_PAGES`] pages.
    pub(crate) async fn pull_request_paths(&self, ready: &ReadyPullRequest) -> Result<Vec<String>> {
        self.ready_here(ready)?;
        let pr = self.show(ready.number).await?;
        if state_of(&pr) != Some("OPEN") {
            bail!("Azure DevOps didn't report the pull request as active");
        }
        if source_commit(&pr) != Some(ready.head.as_str()) {
            bail!("the pull request's head changed on Azure DevOps");
        }
        self.live_base(&pr).await?.require(ready)?;
        let mut paths = Vec::new();
        for page in 0..PATHS_PAGES {
            let compared = self
                .commit_diffs_page(&ready.base_commit, &ready.head, page * PATHS_PAGE)
                .await?;
            let changes = compared["changes"]
                .as_array()
                .context("Azure DevOps didn't list the files the pull request changes")?;
            for change in changes {
                // Its path, and the one it had before a rename; a folder's too.
                for path in [&change["item"]["path"], &change["originalPath"]] {
                    let path = path.as_str().unwrap_or_default().trim_start_matches('/');
                    if !path.is_empty() {
                        paths.push(path.to_owned());
                    }
                }
            }
            if compared["allChangesIncluded"].as_bool() == Some(true) {
                return Ok(paths);
            }
            if changes.len() < PATHS_PAGE {
                bail!("Azure DevOps didn't list every file the pull request changes");
            }
        }
        bail!("Azure DevOps lists only the first 3,000 files a pull request changes")
    }

    /// Pull request `number`, active, from step branch `branch`, as the boss reviews the
    /// review threads a round declined on it (#1894), as
    /// [`GithubCredentials::check_review_pull`] reads one on GitHub: its title, its head and
    /// the base commit Azure DevOps merged it with, and whether the latest `proofkin` status
    /// on its head is the failure a round with only declines sets.
    pub(crate) async fn review_pull_request(
        &self,
        number: u64,
        branch: &str,
    ) -> Result<ReviewPull> {
        let pr = self.show(number).await?;
        if state_of(&pr) != Some("OPEN") {
            bail!("Azure DevOps didn't report the pull request as active");
        }
        if branch_of(&pr["sourceRefName"]) != Some(branch) || !pr["forkSource"].is_null() {
            bail!("the pull request isn't for this step's branch");
        }
        let commit = |field: &str, what: &str| {
            pr[field]["commitId"]
                .as_str()
                .filter(|commit| full_commit(commit))
                .map(str::to_owned)
                .with_context(|| format!("Azure DevOps didn't report the pull request's {what}"))
        };
        let head = commit("lastMergeSourceCommit", "head")?;
        let base = commit("lastMergeTargetCommit", "base")?;
        let title = pr["title"]
            .as_str()
            .context("Azure DevOps didn't report the pull request's title")?
            .to_owned();
        let decline_status = self.decline_status(&head).await?;
        Ok(ReviewPull {
            id: number.to_string(),
            title,
            head,
            base,
            decline_status,
        })
    }

    /// Whether the latest `proofkin` status on `commit` is the failure a review round with only
    /// declines sets there (see [`crate::pulls::reviews::DECLINED_STATUS`]).
    async fn decline_status(&self, commit: &str) -> Result<bool> {
        let listed = self
            .invoke("statuses", &[("commitId", commit.to_owned())], "GET", None)
            .await?;
        let statuses = listed["value"]
            .as_array()
            .context("Azure DevOps didn't list the commit's statuses")?;
        let own = statuses
            .iter()
            .filter(|status| {
                status["context"]["name"].as_str() == Some("proofkin")
                    && status["context"]["genre"].as_str() == Some("proofkin")
            })
            .max_by_key(|status| status["id"].as_u64());
        Ok(own.is_some_and(|status| {
            status["state"].as_str() == Some("failed")
                && status["description"]
                    .as_str()
                    .is_some_and(|said| said.starts_with(DECLINED_STATUS))
        }))
    }

    /// The diff of pull request `pull`, as `git diff` writes it, for the boss's model: what its
    /// head changes since its common commit with its base, as GitHub gives a pull request's
    /// diff. Azure DevOps has no call for a diff: its commit diff (`diffs/commits`) names the
    /// files the head changes, each one's text before and after is read (`items`), and git
    /// compares the two (`git diff --no-index`). It reads up to [`DIFF_FILES`] files, until
    /// the diff holds what the boss's model is shown of one, and says how many it left out.
    pub(crate) async fn pull_request_diff(&self, pull: &ReviewPull) -> Result<String> {
        let compared = self.commit_diffs(&pull.base, &pull.head).await?;
        let common = compared["commonCommit"]
            .as_str()
            .filter(|commit| full_commit(commit))
            .context("Azure DevOps didn't report the pull request's common commit with its base")?;
        let files: Vec<ChangedFile> = compared["changes"]
            .as_array()
            .context("Azure DevOps didn't list the files the pull request changes")?
            .iter()
            .filter_map(ChangedFile::of)
            .collect();
        let mut diff = String::new();
        let mut read = 0;
        for file in &files {
            if read == DIFF_FILES || diff.len() >= crate::signoff::PATCH_EXCERPT {
                break;
            }
            let before = match &file.before {
                Some(path) => Some(self.item_text(path, common).await?),
                None => None,
            };
            let after = match &file.after {
                Some(path) => Some(self.item_text(path, &pull.head).await?),
                None => None,
            };
            diff.push_str(&file.diff(before, after).await?);
            read += 1;
        }
        if read < files.len() {
            let left = files.len() - read;
            writeln!(diff, "[... {left} more changed files not shown]").expect("a String");
        }
        if compared["allChangesIncluded"].as_bool() == Some(false) {
            diff.push_str("[... Azure DevOps didn't list every file it changes]\n");
        }
        Ok(diff)
    }

    /// The text of file `path` at `commit`, as Azure DevOps gives it (`items`), its path in a
    /// file az reads.
    async fn item_text(&self, path: &str, commit: &str) -> Result<FileText> {
        let files = AzFiles::new()?;
        let named = files.write("path.txt", &format!("/{path}"))?;
        let query = vec![
            format!("path=@{}", named.display()),
            format!("versionDescriptor.version={commit}"),
            "versionDescriptor.versionType=commit".to_owned(),
            "includeContent=true".to_owned(),
            "includeContentMetadata=true".to_owned(),
        ];
        let short: String = commit.chars().take(7).collect();
        let item = self
            .git_query("items", &[], query)
            .await
            .with_context(|| format!("reading {} at `{short}`", plain(path)))?;
        let binary = item["contentMetadata"]["isBinary"].as_bool() == Some(true);
        Ok(match item["content"].as_str() {
            Some(text) if !binary && !text.contains('\0') => FileText::Text(text.to_owned()),
            _ => FileText::Binary,
        })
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

    fn confirm_account(&self, profile: &Profile, _slug: &str) -> Result<()> {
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
        self.ready_here(ready)?;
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
                            let target = self.live_base(&pr).await?;
                            target.require(ready)?;
                            let with_ci = !builds.is_empty();
                            let tested = if with_ci {
                                tested_base(&pr)?
                            } else {
                                checked_base.as_deref().context(
                                    "no Azure Pipelines build validation applies to the pull \
                                     request, and its folder's agent sent no record of the \
                                     checks it ran without CI",
                                )?
                            };
                            if strict && target.commit != tested {
                                return Ok(PlanMergeCheck::Behind {
                                    base: target.branch,
                                });
                            }
                            let id = ready.number.to_string();
                            return Ok(if with_ci {
                                PlanMergeCheck::Ready(id, target)
                            } else {
                                PlanMergeCheck::WithoutCi(id, target)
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

    /// [`PullState::Merged`] once the pull request completed, by the boss (`by_boss`) at the
    /// ready head by this account (with a token, whose user Azure DevOps doesn't name here,
    /// at the ready head), [`PullState::Closed`] once abandoned, [`PullState::Open`] while
    /// active.
    async fn pull_state(&self, _slug: &str, ready: &ReadyPullRequest) -> Result<PullState> {
        let pr = self.show(ready.number).await?;
        match state_of(&pr) {
            Some("OPEN") => return Ok(PullState::Open),
            Some("CLOSED") => return Ok(PullState::Closed),
            Some("MERGED") => {}
            _ => bail!("Azure DevOps didn't report whether the pull request is active"),
        }
        let by = pr["closedBy"]["uniqueName"].as_str();
        let by_boss = source_commit(&pr) == Some(ready.head.as_str())
            && match &self.account {
                RepoAccount::AzLogin { user } => by.is_some_and(|by| by.eq_ignore_ascii_case(user)),
                _ => true,
            };
        Ok(PullState::Merged { by_boss })
    }

    /// Once the pull request completed, the commit its completion pushed to the target branch.
    async fn pull_merge_commit(
        &self,
        _slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Option<String>> {
        let pr = self.show(ready.number).await?;
        if state_of(&pr) != Some("MERGED") {
            return Ok(None);
        }
        let commit = pr["lastMergeCommit"]["commitId"]
            .as_str()
            .filter(|commit| !commit.is_empty())
            .context("Azure DevOps didn't say which commit the pull request completed as")?;
        Ok(Some(commit.to_owned()))
    }

    /// Completes the pull request at its ready head, with the first merge type its target
    /// branch's merge strategy policy allows (#2496, see [`MergeRules::azure_merge`]), a
    /// merge commit without one, and never bypassing a policy: Azure DevOps refuses when its
    /// head moved, or while a blocking policy hasn't passed. A squash keeps every trailer of
    /// the pull request's commits (see [`crate::pulls::merge_rules::squash_message`]). A
    /// refusal, a policy that allows no merge type, or no completion in [`MERGE_WAIT`], is a
    /// [`MergeRefusal`].
    async fn merge(
        &self,
        _slug: &str,
        _id: &str,
        ready: &ReadyPullRequest,
        still_may: crate::github::StillMay<'_>,
        may: &crate::pulls::MayMerge<'_>,
    ) -> Result<crate::github::MergeStart> {
        let base = &ready.base;
        let rules = self.merge_rules(base).await;
        if let Some(error) = &rules.policies_error {
            // Azure DevOps itself refuses a merge type a policy doesn't allow.
            eprintln!(
                "{}",
                crate::redact::redact(&format!(
                    "pull request #{}: couldn't read the {base} branch's policies, so \
                     it completes with a merge commit: {error}",
                    ready.number
                ))
                .0
            );
        }
        let Some(merge) = rules.azure_merge() else {
            return Err(MergeRefusal::new(format!(
                "the {base} branch's merge strategy policy allows no merge type the \
                 boss completes a pull request with"
            ))
            .into());
        };
        let messages = match merge {
            AzureMerge::Squash => Some(
                self.commit_messages(ready.number)
                    .await
                    .context("couldn't read the pull request's commits for its squash commit")?,
            ),
            _ => None,
        };
        let pr = self.show(ready.number).await?;
        self.live_base(&pr).await?.require(ready)?;
        let message = match messages {
            Some(messages) => {
                let title = pr["title"].as_str().unwrap_or_default();
                let (subject, body) =
                    crate::pulls::merge_rules::squash_message(title, ready.number, &messages);
                if body.is_empty() {
                    subject
                } else {
                    format!("{subject}\n\n{body}")
                }
            }
            None => format!("Merge pull request {}", ready.number),
        };
        let body = json!({
            "status": "completed",
            "lastMergeSourceCommit": { "commitId": ready.head },
            "completionOptions": {
                "mergeStrategy": merge.strategy(),
                "deleteSourceBranch": false,
                "transitionWorkItems": false,
                "mergeCommitMessage": message,
            },
        });
        let route = [("pullRequestId", ready.number.to_string())];
        if !still_may() {
            return Ok(crate::github::MergeStart::Kept);
        }
        may(crate::pulls::MergeWrite::Merge)?;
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
                    return Ok(crate::github::MergeStart::Merged);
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

    async fn changed_paths(
        &self,
        _host: &str,
        _slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Vec<String>> {
        self.pull_request_paths(ready).await
    }

    async fn comment(&self, id: &str, body: &str) -> Result<()> {
        AzureRepos::comment(self, Self::number(id)?, body).await
    }

    async fn update_branch(
        &self,
        _host: &str,
        _slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<BranchUpdate> {
        self.update_pull_branch(ready).await
    }

    async fn check_unattended(
        &self,
        _host: &str,
        _slug: &str,
        pull: &PullRef,
        branch: &str,
        signed: &str,
        seen: &mut UnattendedSeen,
    ) -> Result<UnattendedPull> {
        self.check_unattended_pull(pull, branch, signed, seen).await
    }

    /// Behind when its base branch moved on from the commit its builds merged it with, as
    /// [`Self::check_ready`] finds it under the strict merge queue.
    async fn behind_base(&self, _slug: &str, ready: &ReadyPullRequest) -> Result<Option<String>> {
        self.ready_here(ready)?;
        let pr = self.show(ready.number).await?;
        if source_commit(&pr) != Some(ready.head.as_str()) {
            bail!("the pull request's head changed on Azure DevOps");
        }
        let base = self.live_base(&pr).await?;
        base.require(ready)?;
        let behind = base.commit != tested_base(&pr)?;
        Ok(behind.then_some(base.branch))
    }

    async fn review_pull(&self, _slug: &str, number: u64, branch: &str) -> Result<ReviewPull> {
        self.review_pull_request(number, branch).await
    }

    async fn decline_threads(&self, _slug: &str, pull: &ReviewPull) -> Result<ReviewThreads> {
        self.review_threads(Self::number(&pull.id)?, false).await
    }

    /// Azure DevOps lets an account resolve the review threads it may reply to (Contribute to
    /// pull requests), so a reply it takes is one the boss may resolve: there is nothing to
    /// check first.
    async fn may_resolve(&self, _slug: &str) -> Result<()> {
        Ok(())
    }

    async fn pull_diff(&self, _slug: &str, _number: u64, pull: &ReviewPull) -> Result<String> {
        self.pull_request_diff(pull).await
    }

    async fn answer_decline(&self, answer: &DeclineAnswer) -> Result<()> {
        self.reply_to_decline(answer).await
    }

    async fn thread_comments(&self, thread: &str) -> Result<Vec<String>> {
        let [pull, (_, id)] = thread_route(thread)?;
        let id: u64 = id.parse()?;
        let reply = self
            .invoke("pullRequestThreads", &[pull], "GET", None)
            .await?;
        let found = reply["value"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["id"].as_u64() == Some(id) && t["isDeleted"].as_bool() != Some(true))
            .context("Azure DevOps no longer lists the review thread")?;
        let comments = written_comments(id, found);
        Ok(comments.into_iter().map(|comment| comment.id).collect())
    }

    async fn reply_resolving(&self, thread: &str, body: &str) -> Result<String> {
        use crate::pulls::reviews::{reply_body, resolving_body};
        let [_, (_, id)] = thread_route(thread)?;
        let posted = self
            .post_reply(thread, &reply_body(&resolving_body(body)))
            .await?;
        let comment = posted["id"]
            .as_u64()
            .context("Azure DevOps didn't confirm that it replied to the review thread")?;
        Ok(format!("{id}/{comment}"))
    }

    async fn resolve_thread(&self, thread: &str) -> Result<()> {
        self.resolve_review(thread).await
    }

    async fn clear_decline_status(&self, _slug: &str, head: &str, description: &str) -> Result<()> {
        self.set_commit_status(head, CommitStatus::Success, description)
            .await
    }

    async fn pull_base(&self, _slug: &str, number: u64) -> Result<PullBase> {
        AzureRepos::pull_base(self, number).await
    }

    async fn branch_head(&self, _slug: &str, branch: &str) -> Result<String> {
        AzureRepos::branch_head(self, branch).await
    }

    async fn batch_trigger_missing(&self, _slug: &str) -> Result<Option<String>> {
        AzureRepos::batch_trigger_missing(self).await
    }

    async fn build_batch(
        &self,
        _slug: &str,
        branch: &str,
        base_head: &str,
        heads: &[(u64, &str)],
        may_write: &crate::pulls::MayWrite<'_>,
    ) -> Result<BatchBuild> {
        AzureRepos::build_batch(self, branch, base_head, heads, may_write).await
    }

    async fn start_batch_ci(
        &self,
        _slug: &str,
        base: &str,
        branch: &str,
        head: &str,
    ) -> Result<BatchCi> {
        AzureRepos::start_batch_ci(self, base, branch, head).await
    }

    async fn batch_checks(
        &self,
        _slug: &str,
        branch: &str,
        head: &str,
        ci: &BatchCi,
    ) -> Result<ChecksVerdict> {
        AzureRepos::batch_checks(self, branch, head, ci).await
    }

    async fn delete_batch_branch(&self, _slug: &str, branch: &str) -> Result<()> {
        AzureRepos::delete_batch_branch(self, branch).await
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

/// Calls Azure DevOps' REST API in `azure`'s organization and project as `rest` says
/// (`az devops invoke`), as `account` with `token`, its body in a file.
async fn call_rest(
    cli: &Cli,
    azure: &AzureRepo,
    account: &RepoAccount,
    token: &str,
    rest: Rest<'_>,
) -> Result<Value> {
    let files = AzFiles::new()?;
    let mut args: Vec<String> = [
        "devops",
        "invoke",
        "--area",
        rest.area,
        "--resource",
        rest.resource,
        "--api-version",
        rest.version,
        "--http-method",
        rest.method,
        "--output",
        "json",
    ]
    .map(str::to_owned)
    .to_vec();
    args.push(format!("--organization={}", azure.organization_url()));
    args.push("--route-parameters".to_owned());
    args.push(format!("project={}", azure.project));
    args.extend(
        rest.route
            .iter()
            .map(|(name, value)| format!("{name}={value}")),
    );
    if !rest.query.is_empty() {
        args.push("--query-parameters".to_owned());
        args.extend(rest.query);
    }
    if let Some(body) = rest.body {
        let path = files.write("body.json", &body.to_string())?;
        args.push("--in-file".to_owned());
        args.push(path.display().to_string());
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    az_json(cli, account, token, &args).await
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

/// The IDs Azure DevOps knows a repository and its project by, as `az repos show` answers them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryIds {
    pub repository: String,
    pub project: String,
}

/// The IDs of `azure`'s repository and its project, as `account` with `token` sees them
/// (`az repos show`). Changes nothing.
pub async fn repository_ids(
    cli: &Cli,
    azure: &AzureRepo,
    account: &RepoAccount,
    token: &str,
) -> Result<RepositoryIds> {
    let (ids, _) = shown_repository(cli, azure, account, token).await?;
    Ok(ids)
}

/// [`repository_ids`], with the repository as `az repos show` answers it.
async fn shown_repository(
    cli: &Cli,
    azure: &AzureRepo,
    account: &RepoAccount,
    token: &str,
) -> Result<(RepositoryIds, Value)> {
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
    let id = |value: &Value, what: &str| {
        value
            .as_str()
            .filter(|id| {
                !id.is_empty() && !id.starts_with('-') && !id.contains(char::is_whitespace)
            })
            .map(str::to_owned)
            .with_context(|| format!("az repos show didn't answer the {what}'s ID"))
    };
    let ids = RepositoryIds {
        repository: id(&shown["id"], "repository")?,
        project: id(&shown["project"]["id"], "project")?,
    };
    Ok((ids, shown))
}

/// [`branch_policies`] of branch `branch`, or without one, of the repository's default branch,
/// as `az repos show` names it; with the branch.
async fn policies_of_branch(
    cli: &Cli,
    azure: &AzureRepo,
    account: &RepoAccount,
    token: &str,
    branch: Option<&str>,
) -> Result<(String, Value)> {
    let (ids, shown) = shown_repository(cli, azure, account, token).await?;
    let branch = match branch {
        Some(branch) => branch,
        None => branch_of(&shown["defaultBranch"])
            .context("az repos show didn't answer the repository's default branch")?,
    };
    let configs = branch_policies(cli, azure, account, token, &ids.repository, branch).await?;
    Ok((branch.to_owned(), configs))
}

/// The policies of branch `branch` of `azure`'s repository, whose ID is `repository_id` (see
/// [`repository_ids`]), as `account` with `token` sees them: the branch's policy
/// configurations (`az repos policy list`), as az answers them. Changes nothing.
pub async fn branch_policies(
    cli: &Cli,
    azure: &AzureRepo,
    account: &RepoAccount,
    token: &str,
    repository_id: &str,
    branch: &str,
) -> Result<Value> {
    let organization = format!("--organization={}", azure.organization_url());
    let project = format!("--project={}", azure.project);
    let id = format!("--repository-id={repository_id}");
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

/// The security namespace of Git repositories' permissions.
const GIT_NAMESPACE: &str = "2e9eb7ed-3c0a-47d4-87c1-0ffdcd83602d";
/// The security namespace of Azure Pipelines' build permissions.
const BUILD_NAMESPACE: &str = "33344d9c-fc72-4d6f-aba5-fa317101a7e9";
/// Git repositories' Contribute permission: pushing to a branch.
const GIT_CONTRIBUTE: u32 = 4;
/// Git repositories' Edit policies permission.
const GIT_EDIT_POLICIES: u32 = 2048;
/// Azure Pipelines' Edit build pipeline permission, which creating one needs.
const BUILD_EDIT_DEFINITION: u32 = 2048;

/// A starter pipeline Connect a repository adds to a repository on Azure Repos whose default
/// branch has no build validation (#1894): its YAML file, committed to the branch, the pipeline
/// that runs it, and that pipeline as a blocking build validation of the branch.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StarterPipeline {
    /// Its YAML file, from the repository's root.
    pub path: String,
    pub yaml: String,
    /// The pipeline's name, and its build validation's.
    pub name: String,
    /// The branch it goes on, and validates.
    pub branch: String,
    /// The pipeline that runs `path` already, which isn't made again.
    pub pipeline: Option<u64>,
    /// `path` is on the branch already: it isn't committed again.
    pub committed: bool,
}

impl StarterPipeline {
    /// What adding it needs the account to may do: each permission's namespace, bit, the token
    /// it is checked on, and its name in words.
    fn needs(&self, ids: &RepositoryIds) -> Vec<(&'static str, u32, String, &'static str)> {
        let repository = format!("repoV2/{}/{}", ids.project, ids.repository);
        let mut needs = Vec::new();
        if !self.committed {
            needs.push((
                GIT_NAMESPACE,
                GIT_CONTRIBUTE,
                repository.clone(),
                "Contribute, on the repository",
            ));
        }
        if self.pipeline.is_none() {
            needs.push((
                BUILD_NAMESPACE,
                BUILD_EDIT_DEFINITION,
                ids.project.clone(),
                "Edit build pipeline, on the project's pipelines",
            ));
        }
        needs.push((
            GIT_NAMESPACE,
            GIT_EDIT_POLICIES,
            repository,
            "Edit policies, on the repository",
        ));
        needs
    }
}

/// The permissions adding `starter` to `azure`'s repository (see [`add_starter_pipeline`])
/// needs that `account` with `token` lacks, in words, as Azure DevOps evaluates them for it
/// (its security API, through `az devops invoke`); empty: it may add it. Changes nothing.
pub async fn starter_permissions_lacking(
    cli: &Cli,
    azure: &AzureRepo,
    account: &RepoAccount,
    token: &str,
    ids: &RepositoryIds,
    starter: &StarterPipeline,
) -> Result<Vec<&'static str>> {
    let mut lacking = Vec::new();
    for (namespace, bit, on, words) in starter.needs(ids) {
        let answer = call_rest(
            cli,
            azure,
            account,
            token,
            Rest {
                area: "security",
                resource: "permissions",
                route: vec![
                    ("securityNamespaceId", namespace.to_owned()),
                    ("permissions", bit.to_string()),
                ],
                query: vec![format!("tokens={on}")],
                method: "GET",
                body: None,
                version: API_VERSION,
            },
        )
        .await
        .with_context(|| format!("reading whether the account has {words}"))?;
        let has = answer["value"][0]
            .as_bool()
            .with_context(|| format!("Azure DevOps didn't say whether the account has {words}"))?;
        if !has {
            lacking.push(words);
        }
    }
    Ok(lacking)
}

/// The commit branch `branch` of `azure`'s repository is at, as `account` with `token` sees it
/// (`az repos ref list`). Changes nothing.
pub async fn branch_tip(
    cli: &Cli,
    azure: &AzureRepo,
    account: &RepoAccount,
    token: &str,
    branch: &str,
) -> Result<String> {
    let organization = format!("--organization={}", azure.organization_url());
    let project = format!("--project={}", azure.project);
    let repository = format!("--repository={}", azure.repository);
    let filter = format!("--filter=heads/{branch}");
    let refs = az_json(
        cli,
        account,
        token,
        &[
            "repos",
            "ref",
            "list",
            &organization,
            &project,
            &repository,
            &filter,
            "--output",
            "json",
        ],
    )
    .await?;
    let name = format!("refs/heads/{branch}");
    refs.as_array()
        .into_iter()
        .flatten()
        .find(|r| r["name"].as_str() == Some(name.as_str()))
        .and_then(|r| r["objectId"].as_str())
        .filter(|id| !id.is_empty() && !id.starts_with('-'))
        .map(str::to_owned)
        .with_context(|| format!("Azure DevOps has no branch {branch} in {}", azure.slug()))
}

/// Azure DevOps' error for an item a commit doesn't have.
const ITEM_NOT_FOUND: &str = "TF401174";

/// The text of file `path`, from the repository's root, at `commit` of `azure`'s repository, as
/// `account` with `token` reads it (Git's items API); `None` when the commit has no such file.
/// Changes nothing.
pub async fn file_at(
    cli: &Cli,
    azure: &AzureRepo,
    account: &RepoAccount,
    token: &str,
    commit: &str,
    path: &str,
) -> Result<Option<String>> {
    let files = AzFiles::new()?;
    let named = files.write("path.txt", &format!("/{path}"))?;
    let item = call_rest(
        cli,
        azure,
        account,
        token,
        Rest {
            area: "git",
            resource: "items",
            route: vec![("repositoryId", azure.repository.clone())],
            query: vec![
                format!("path=@{}", named.display()),
                format!("versionDescriptor.version={commit}"),
                "versionDescriptor.versionType=commit".to_owned(),
                "includeContent=true".to_owned(),
            ],
            method: "GET",
            body: None,
            version: API_VERSION,
        },
    )
    .await;
    match item {
        Ok(item) => item["content"]
            .as_str()
            .map(|text| Some(text.to_owned()))
            .with_context(|| format!("Azure DevOps didn't give the text of {}", plain(path))),
        Err(e) if format!("{e:#}").contains(ITEM_NOT_FOUND) => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", plain(path))),
    }
}

/// Adds `starter` to `azure`'s repository, whose IDs are `ids`, as `account` with `token`:
/// commits its YAML file to its branch at the branch's tip, unless it is there already (Git's
/// pushes API, which refuses a branch that moved, or whose policies take changes only through
/// pull requests), creates the pipeline that runs it without running it
/// (`az pipelines create`), unless there is one, and makes that pipeline a blocking build
/// validation of the branch (`az repos policy build create`). Its pipeline's ID.
pub async fn add_starter_pipeline(
    cli: &Cli,
    azure: &AzureRepo,
    account: &RepoAccount,
    token: &str,
    ids: &RepositoryIds,
    starter: &StarterPipeline,
) -> Result<u64> {
    let organization = format!("--organization={}", azure.organization_url());
    let project = format!("--project={}", azure.project);
    let repository = format!("--repository={}", azure.repository);
    let branch = &starter.branch;
    if !starter.committed {
        let name = format!("refs/heads/{branch}");
        let tip = branch_tip(cli, azure, account, token, branch).await?;
        let push = json!({
            "refUpdates": [{ "name": name, "oldObjectId": tip }],
            "commits": [{
                "comment": format!("Add {}: a starter pipeline that runs the checks", starter.path),
                "changes": [{
                    "changeType": "add",
                    "item": { "path": format!("/{}", starter.path) },
                    "newContent": { "content": starter.yaml, "contentType": "rawtext" },
                }],
            }],
        });
        call_rest(
            cli,
            azure,
            account,
            token,
            Rest {
                area: "git",
                resource: "pushes",
                route: vec![("repositoryId", azure.repository.clone())],
                query: Vec::new(),
                method: "POST",
                body: Some(&push),
                version: API_VERSION,
            },
        )
        .await
        .with_context(|| format!("committing {} to the {branch} branch", starter.path))?;
    }
    let files = AzFiles::new()?;
    let name = files.write("name.txt", &starter.name)?;
    let pipeline = match starter.pipeline {
        Some(id) => id,
        None => {
            let name_arg = format!("--name=@{}", name.display());
            let branch_arg = format!("--branch={branch}");
            let yml = format!("--yml-path={}", starter.path);
            let created = az_json(
                cli,
                account,
                token,
                &[
                    "pipelines",
                    "create",
                    &name_arg,
                    &organization,
                    &project,
                    &repository,
                    "--repository-type=tfsgit",
                    &branch_arg,
                    &yml,
                    "--skip-first-run=true",
                    "--output",
                    "json",
                ],
            )
            .await
            .with_context(|| {
                let committed = if starter.committed {
                    String::new()
                } else {
                    format!(" ({} is committed to the {branch} branch)", starter.path)
                };
                format!(
                    "creating the pipeline that runs {}{committed}",
                    starter.path
                )
            })?;
            created["id"]
                .as_u64()
                .context("az pipelines create didn't answer the pipeline's ID")?
        }
    };
    let display = format!("--display-name=@{}", name.display());
    let definition = format!("--build-definition-id={pipeline}");
    let repository_id = format!("--repository-id={}", ids.repository);
    let branch_ref = format!("--branch=refs/heads/{branch}");
    az_json(
        cli,
        account,
        token,
        &[
            "repos",
            "policy",
            "build",
            "create",
            &organization,
            &project,
            &repository_id,
            &branch_ref,
            &definition,
            &display,
            "--blocking=true",
            "--enabled=true",
            "--manual-queue-only=false",
            "--queue-on-source-update-only=false",
            "--valid-duration=720",
            "--output",
            "json",
        ],
    )
    .await
    .with_context(|| {
        format!(
            "making pipeline {pipeline} a build validation of the {branch} branch (the pipeline \
             is made)"
        )
    })?;
    Ok(pipeline)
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

/// The comments people wrote on `thread`, a pull request's thread `id` as Azure DevOps lists
/// it, in order.
fn written_comments(id: u64, thread: &Value) -> Vec<HostComment> {
    thread["comments"]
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
        .collect()
}

/// Whether `commit` is a full commit ID.
fn full_commit(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The query of Azure DevOps' commit diff of commit `target` since its common commit with
/// commit `base` (`diffs/commits`).
fn diffs_query(base: &str, target: &str) -> Vec<String> {
    vec![
        format!("baseVersion={base}"),
        "baseVersionType=commit".to_owned(),
        format!("targetVersion={target}"),
        "targetVersionType=commit".to_owned(),
        "diffCommonCommit=true".to_owned(),
    ]
}

/// A file a pull request changes, as Azure DevOps' commit diff lists it: its path before the
/// change (none when the change adds it) and after it (none when the change deletes it).
#[derive(Debug, PartialEq, Eq)]
struct ChangedFile {
    before: Option<String>,
    after: Option<String>,
}

/// A file's text as Azure DevOps gives it, or that it is binary.
enum FileText {
    Text(String),
    Binary,
}

impl ChangedFile {
    /// The file `change`, one of a commit diff's changes, is about; none for a folder.
    fn of(change: &Value) -> Option<Self> {
        let item = &change["item"];
        if item["isFolder"].as_bool() == Some(true)
            || item["gitObjectType"]
                .as_str()
                .is_some_and(|kind| kind != "blob")
        {
            return None;
        }
        let path = item["path"].as_str()?.trim_start_matches('/');
        if path.is_empty() {
            return None;
        }
        let kinds: Vec<&str> = change["changeType"]
            .as_str()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .collect();
        let original = change["originalPath"]
            .as_str()
            .map(|original| original.trim_start_matches('/'))
            .filter(|original| !original.is_empty());
        // A file renamed from a path Azure DevOps doesn't give shows as added.
        let before = match original {
            Some(original) => Some(original),
            None if kinds.contains(&"rename") => None,
            None => Some(path),
        };
        Some(Self {
            before: before
                .filter(|_| !kinds.contains(&"add"))
                .map(str::to_owned),
            after: (!kinds.contains(&"delete")).then(|| path.to_owned()),
        })
    }

    /// Its part of the pull request's diff, as `git diff` writes it: its header, and the hunks
    /// git finds between its text `before` and `after` the change (`git diff --no-index`);
    /// nothing when the two are the same.
    async fn diff(&self, before: Option<FileText>, after: Option<FileText>) -> Result<String> {
        let side = |path: &Option<String>, prefix: &str| {
            path.as_deref()
                .map_or_else(|| "/dev/null".to_owned(), |path| format!("{prefix}{path}"))
        };
        let (old, new) = (side(&self.before, "a/"), side(&self.after, "b/"));
        // A file added or deleted is named on both sides of its header, as git names it.
        let a_path = self.before.as_deref().or(self.after.as_deref());
        let b_path = self.after.as_deref().or(self.before.as_deref());
        let header = format!(
            "diff --git a/{} b/{}\n",
            a_path.unwrap_or_default(),
            b_path.unwrap_or_default()
        );
        let text = |side: Option<FileText>| match side {
            Some(FileText::Text(text)) => Some(text),
            Some(FileText::Binary) => None,
            None => Some(String::new()),
        };
        let binary = format!("{header}Binary files {old} and {new} differ\n");
        let (Some(was), Some(is)) = (text(before), text(after)) else {
            return Ok(binary);
        };
        if was == is {
            return Ok(String::new());
        }
        let files = AzFiles::new()?;
        let (was, is) = (files.write("before", &was)?, files.write("after", &is)?);
        let out = tokio::process::Command::new("git")
            .args([
                "diff",
                "--no-index",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
            ])
            .arg("--")
            .arg(&was)
            .arg(&is)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .context("running git diff")?;
        // git diff --no-index exits with 1 when the files differ.
        if out.status.code() != Some(1) {
            bail!(
                "git couldn't compare {}: {}",
                plain(b_path.unwrap_or_default()),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let said = String::from_utf8_lossy(&out.stdout);
        Ok(match said.find("\n@@") {
            Some(at) => format!("{header}--- {old}\n+++ {new}\n{}", &said[at + 1..]),
            None => binary,
        })
    }
}

fn tested_base(pr: &Value) -> Result<&str> {
    pr["lastMergeTargetCommit"]["commitId"]
        .as_str()
        .filter(|commit| full_commit(commit))
        .context("Azure DevOps didn't report the base it merged the pull request with")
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
        source_commit: source_commit(pr).map(str::to_owned),
        head_author: None,
        base,
        base_commit: None,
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
        head_checks: None,
        policies_unmet: Vec::new(),
        approval: None,
        approved: false,
        description: pr["description"].as_str().map(described),
    }
}

/// A pull request's description as Azure DevOps has it.
fn described(text: &str) -> Current {
    Current {
        host: Host::AzureRepos,
        text: text.to_owned(),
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
        .filter(|evaluation| counts_as_build(evaluation))
        .map(build_of)
        .collect())
}

/// Whether a policy evaluation is of a blocking build validation that applies to its pull
/// request.
fn counts_as_build(evaluation: &Value) -> bool {
    let config = &evaluation["configuration"];
    blocking(config)
        && is_build_policy(config)
        && evaluation["status"].as_str() != Some("notApplicable")
}

/// The build validation a policy evaluation is of, as it stands (see [`builds_of`]).
fn build_of(evaluation: &Value) -> Build {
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
        _ if context["buildIsNotCurrent"].as_bool() == Some(true) => BuildState::NotStarted {
            why: "its last build ran on an earlier merge of the pull request",
            now: false,
        },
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
}

/// What each blocking branch policy that hasn't passed still needs of pull request `pr` (as
/// `az repos pr show` shows it), in its policy `evaluations` (#2496): a build validation by
/// how its build stands, the approvals the minimum number of reviewers still needs, the
/// required reviewers who haven't approved, the comments to resolve, a linked work item, a
/// status check; any other policy by its name.
fn unmet_policies(evaluations: &Value, pr: &Value) -> Vec<UnmetPolicy> {
    let mut unmet = Vec::new();
    for evaluation in evaluations.as_array().into_iter().flatten() {
        let config = &evaluation["configuration"];
        if !blocking(config) {
            continue;
        }
        let kind = policy_kind(config);
        let mut comments = false;
        let (text, person) = if kind == PolicyKind::Build {
            if !counts_as_build(evaluation) {
                continue;
            }
            let label = settings_name(config);
            match build_of(evaluation).state {
                BuildState::Passed => continue,
                BuildState::Failed => (format!("build validation `{label}` failed"), true),
                BuildState::Running => (
                    format!("build validation `{label}` is still running"),
                    false,
                ),
                BuildState::NotStarted { why, .. } => (
                    format!("build validation `{label}` hasn't started: {why}"),
                    false,
                ),
            }
        } else {
            if policy_met(evaluation) {
                continue;
            }
            let status = evaluation["status"].as_str();
            let rejected = matches!(status, Some("rejected" | "broken"));
            match kind {
                PolicyKind::MinimumReviewers => (reviewers_needed(config, pr), true),
                PolicyKind::RequiredReviewers => (required_reviewers(pr), true),
                PolicyKind::Comments => {
                    comments = true;
                    ("comments to be resolved".to_owned(), true)
                }
                PolicyKind::WorkItems => {
                    ("a work item linked to the pull request".to_owned(), true)
                }
                PolicyKind::Status => {
                    let settings = &config["settings"];
                    let label = match (
                        settings["statusGenre"].as_str().filter(|g| !g.is_empty()),
                        settings["statusName"].as_str().filter(|n| !n.is_empty()),
                    ) {
                        (Some(genre), Some(name)) => format!("{genre}/{name}"),
                        (None, Some(name)) => name.to_owned(),
                        _ => policy_name(config),
                    };
                    let label = crate::pulls::merge_rules::plain(&label).replace('`', "'");
                    let text = if rejected {
                        format!("status check `{label}` to succeed: it failed")
                    } else {
                        format!("status check `{label}` to succeed")
                    };
                    (text, rejected)
                }
                _ => {
                    let name = policy_name(config).replace('`', "'");
                    if rejected {
                        (
                            format!("branch policy `{name}` to pass: it rejected the pull request"),
                            true,
                        )
                    } else {
                        (format!("branch policy `{name}` to pass"), false)
                    }
                }
            }
        };
        unmet.push(UnmetPolicy {
            rule: MergeRule {
                text,
                links: Vec::new(),
            },
            person,
            comments,
            approval: matches!(
                kind,
                PolicyKind::MinimumReviewers | PolicyKind::RequiredReviewers
            ),
        });
    }
    unmet
}

/// Whether a policy other than a build validation has passed, or doesn't apply, by its
/// `evaluation`.
fn policy_met(evaluation: &Value) -> bool {
    let expired = evaluation["context"]["isExpired"].as_bool() == Some(true);
    let status = evaluation["status"].as_str();
    matches!(status, Some("approved" | "notApplicable")) && !expired
}

/// Whether pull request `pr` has the approvals its blocking reviewer policies need, by its policy
/// `evaluations` (see [`Status::approved`]). A branch without such a policy asks nobody.
fn approved(evaluations: &Value, pr: &Value) -> bool {
    let reviewers = pr["reviewers"].as_array().map_or(&[][..], Vec::as_slice);
    let rejected =
        (reviewers.iter()).any(|reviewer| reviewer["vote"].as_i64().is_some_and(|vote| vote < 0));
    let policies: Vec<&Value> = (evaluations.as_array().into_iter().flatten())
        .filter(|evaluation| {
            let config = &evaluation["configuration"];
            blocking(config)
                && matches!(
                    policy_kind(config),
                    PolicyKind::MinimumReviewers | PolicyKind::RequiredReviewers
                )
        })
        .collect();
    !rejected
        && policies.iter().all(|evaluation| policy_met(evaluation))
        && (policies.iter()).any(|evaluation| evaluation["status"] == "approved")
}

/// The approval pull request `pr` still needs by the blocking reviewer policies in its policy
/// `evaluations` that it doesn't meet (#4783): how many, for which files, and whose. None when
/// it meets them, and while a reviewer rejects it or waits for its author.
fn approval_need(evaluations: &Value, pr: &Value) -> Option<ApprovalNeed> {
    let vote = |reviewer: &Value| reviewer["vote"].as_i64().unwrap_or_default();
    let reviewers = pr["reviewers"].as_array().map_or(&[][..], Vec::as_slice);
    if reviewers.iter().any(|reviewer| vote(reviewer) < 0) {
        return None;
    }
    let author = pr["createdBy"]["id"].as_str();
    let mut need: Option<ApprovalNeed> = None;
    let mut anyone: Vec<ApprovalPerson> = Vec::new();
    for evaluation in evaluations.as_array().into_iter().flatten() {
        let config = &evaluation["configuration"];
        let kind = policy_kind(config);
        if !blocking(config) || policy_met(evaluation) {
            continue;
        }
        let settings = &config["settings"];
        let set = |key: &str| settings[key].as_bool() == Some(true);
        // Whom a policy may still wait for: `again`, also those who approved an earlier push.
        let waits_for = |reviewer: &&Value, again: bool| {
            (again || vote(reviewer) < 5)
                && (author.is_none() || reviewer["id"].as_str() != author)
                && !build_service(reviewer)
        };
        match kind {
            PolicyKind::MinimumReviewers => {
                let need = need.get_or_insert_default();
                let lacking = approvals_lacking(config, pr);
                need.approvals = need.approvals.max(u32::try_from(lacking).ok());
                need.approvals = need.approvals.filter(|&lacking| lacking > 0);
                need.not_last_pusher |= set("blockLastPusherVote");
                let again = lacking == 0
                    && (set("requireVoteOnLastIteration") || set("requireVoteOnEachIteration"));
                let waited = reviewers.iter().filter(|r| waits_for(r, again));
                anyone.extend(waited.filter_map(approval_person));
            }
            PolicyKind::RequiredReviewers => {
                let need = need.get_or_insert_default();
                let listed = |value: &Value| -> Vec<String> {
                    let items = value.as_array().into_iter().flatten();
                    items
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                };
                let ids = listed(&settings["requiredReviewerIds"]);
                let named = |reviewer: &&Value| match reviewer["id"].as_str() {
                    Some(id) if !ids.is_empty() => ids.iter().any(|i| i.eq_ignore_ascii_case(id)),
                    _ => reviewer["isRequired"].as_bool() == Some(true),
                };
                let waited = reviewers.iter().filter(|r| waits_for(r, false));
                need.people
                    .extend(waited.filter(named).filter_map(approval_person));
                let mut folders = listed(&settings["filenamePatterns"]);
                if folders.is_empty() {
                    folders.push("/".to_owned());
                }
                folders.retain(|folder| !need.folders.contains(folder));
                need.folders.extend(folders);
            }
            _ => {}
        }
    }
    let mut need = need?;
    if need.folders.is_empty() {
        need.people = anyone;
    }
    need.author = pr["createdBy"]["uniqueName"].as_str().map(str::to_owned);
    need.not.extend(need.author.clone());
    // One who approved an earlier push may have to again: then they are among its people.
    need.approved_by = (reviewers.iter())
        .filter(|reviewer| vote(reviewer) >= 5 && !build_service(reviewer))
        .filter_map(approval_person)
        .filter(|person| !person.team && !need.people.contains(person))
        .map(|person| person.name)
        .filter(|name| need.author.as_ref() != Some(name))
        .collect();
    Some(need)
}

/// Whether `identity` is the account Azure Pipelines builds with.
fn build_service(identity: &Value) -> bool {
    let has = |key: &str, text: &str| identity[key].as_str().is_some_and(|v| v.contains(text));
    has("displayName", "Build Service (") || has("uniqueName", "Build\\")
}

fn approval_person(identity: &Value) -> Option<ApprovalPerson> {
    let text = |key: &str| {
        identity[key]
            .as_str()
            .filter(|text| !text.trim().is_empty())
    };
    let shown = text("displayName");
    // A group's sign-in name is only an address of its record.
    let team = identity["isContainer"].as_bool() == Some(true);
    let name = if team { shown } else { None }
        .or(text("uniqueName"))
        .or(shown)?;
    Some(ApprovalPerson {
        name: name.to_owned(),
        shown: shown.map(str::to_owned),
        team,
    })
}

/// A branch policy's own name, as its configuration gives it ("CI"), else [`policy_name`];
/// without backticks, for the step's words.
fn settings_name(config: &Value) -> String {
    let name = match config["settings"]["displayName"].as_str() {
        Some(name) if !name.trim().is_empty() => crate::pulls::merge_rules::plain(name),
        _ => policy_name(config),
    };
    name.replace('`', "'")
}

/// The reviewers of pull request `pr` (as `az repos pr show` shows them) whose vote is
/// `wanted`, by their names, for the step's words.
fn reviewers_voting(pr: &Value, wanted: impl Fn(&Value) -> bool) -> Vec<String> {
    pr["reviewers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|reviewer| wanted(reviewer))
        .filter_map(|reviewer| {
            reviewer["displayName"]
                .as_str()
                .or(reviewer["uniqueName"].as_str())
                .filter(|name| !name.trim().is_empty())
        })
        .map(|name| {
            format!(
                "`{}`",
                crate::pulls::merge_rules::plain(name).replace('`', "'")
            )
        })
        .collect()
}

/// How many approving votes a minimum number of reviewers policy (its configuration `config`)
/// requires.
fn approvals_required(config: &Value) -> u64 {
    config["settings"]["minimumApproverCount"]
        .as_u64()
        .unwrap_or(1)
        .max(1)
}

/// How many of them pull request `pr` lacks, those of its author counting only when the policy
/// lets them.
fn approvals_lacking(config: &Value, pr: &Value) -> u64 {
    let settings = &config["settings"];
    let author = pr["createdBy"]["id"].as_str();
    let author_counts = settings["creatorVoteCounts"].as_bool() == Some(true);
    let approved = pr["reviewers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|reviewer| {
            reviewer["vote"].as_i64().unwrap_or_default() >= 5
                && (author_counts || author.is_none() || reviewer["id"].as_str() != author)
        })
        .count() as u64;
    approvals_required(config).saturating_sub(approved)
}

/// What a minimum number of reviewers policy (its configuration `config`) still needs of pull
/// request `pr`: the approving votes it lacks, those of its author counting only when the
/// policy lets them; else the reviewers who rejected it or wait for its author.
fn reviewers_needed(config: &Value, pr: &Value) -> String {
    let lacking = approvals_lacking(config, pr);
    if lacking > 0 {
        let required = approvals_required(config);
        return format!("{lacking} of {required} approving reviews still needed");
    }
    let rejected = reviewers_voting(pr, |r| r["vote"].as_i64() == Some(-10));
    if !rejected.is_empty() {
        return format!("the reviewers who rejected it ({})", rejected.join(", "));
    }
    let waiting = reviewers_voting(pr, |r| r["vote"].as_i64() == Some(-5));
    if !waiting.is_empty() {
        return format!(
            "the reviewers who wait for the author ({})",
            waiting.join(", ")
        );
    }
    "the minimum number of reviewers policy to pass".to_owned()
}

/// What a required reviewers policy still needs of pull request `pr`: the required reviewers
/// who haven't approved it.
fn required_reviewers(pr: &Value) -> String {
    let missing = reviewers_voting(pr, |r| {
        r["isRequired"].as_bool() == Some(true) && r["vote"].as_i64().unwrap_or_default() < 5
    });
    match missing.len() {
        0 => "the required reviewers to approve".to_owned(),
        1 => format!("required reviewer {} to approve", missing[0]),
        _ => format!("required reviewers {} to approve", missing.join(", ")),
    }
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
    let checks = builds.iter().map(|build| HeadCheck {
        name: build.name.clone(),
        state: match build.state {
            BuildState::Passed => CheckState::Passed,
            BuildState::Failed => CheckState::Failed,
            _ => CheckState::Pending,
        },
    });
    status.head_checks = Some(checks.collect());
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

    /// Issue #4643: a description az didn't give whole isn't written back without what is
    /// missing: the update fails, saying so, and is made once az gives it whole.
    #[tokio::test]
    async fn an_azure_description_az_didnt_give_whole_isnt_written() {
        let commit = "a".repeat(40);
        let text = format!(
            "Déjà vu 😀\r\n\r\n{}\r\nAfter.\n",
            crate::pulls::body::marked("It ran.")
        );
        let mut pr = active_pull_request(&commit);
        pr["description"] = json!(text);
        let fake = FakeAz::new(json!({ "user": USER, "prs": [pr], "dropsNonAscii": true }));
        let azure = fake.repos();
        let head = HeadChecks::of(&azure.status(7).await.unwrap(), &commit);
        let error = azure.update_description(7, &head).await.unwrap_err();
        assert!(
            format!("{error:#}").contains("the Azure CLI didn't give the whole description"),
            "{error:#}"
        );
        assert_eq!(fake.state()["prs"][0]["description"], text);

        fake.change(|state| state["dropsNonAscii"] = json!(false));
        azure.update_description(7, &head).await.unwrap();
        let line = "It ran.\n\n**Head commit** `aaaaaaaaaaaa`: no result from its checks yet.";
        assert_eq!(
            fake.state()["prs"][0]["description"],
            text.replace("It ran.", line)
        );
        assert_eq!(fake.lines("descriptions.jsonl").len(), 1);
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
            base: "main".into(),
            base_commit: "b".repeat(40),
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
            Ok(PlanMergeCheck::Ready(id, base)) => {
                assert_eq!(id, "7");
                assert_eq!(base.branch, "main");
                assert_eq!(base.commit, "b".repeat(40));
            }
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
        azure
            .merge("acme/app/app", "7", &ready, &|| true, &|_| Ok(()))
            .await
            .unwrap();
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

    /// Issue #2496: Azure DevOps' comment requirements policy keeps a pull request waiting
    /// while a conversation is open, and the step names it, with its link, as it names
    /// GitHub's rule; each other blocking policy that hasn't passed is named by what it
    /// still needs. The boss doesn't merge, and never bypasses the policies.
    #[tokio::test]
    async fn azures_comment_requirements_policy_keeps_the_pull_request_waiting_and_is_named() {
        let head = "a".repeat(40);
        let mut pr = active_pull_request(&head);
        pr["createdBy"] = json!({ "id": "author-id", "uniqueName": USER });
        pr["reviewers"] = json!([
            { "id": "author-id", "uniqueName": USER, "vote": 10 },
            { "id": "r-id", "uniqueName": REVIEWER, "displayName": "Rae", "vote": 10 },
            { "id": "q-id", "uniqueName": "q@example.com", "displayName": "Quinn", "vote": 0,
              "isRequired": true },
        ]);
        let mut reviewers = policy("Minimum number of reviewers", None, true, "rejected");
        reviewers["configuration"]["settings"] = json!({ "minimumApproverCount": 2 });
        let fake = FakeAz::new(json!({
            "user": USER,
            "prs": [pr],
            "policies": [
                policy("Comment requirements", None, true, "rejected"),
                reviewers,
                policy("Required reviewers", None, true, "running"),
                policy("Build", Some("CI"), true, "running"),
                policy("Work item linking", None, true, "rejected"),
                policy("Build", Some("lint"), false, "rejected"),
            ],
            "branchPolicies": [{
                "isBlocking": true,
                "isEnabled": true,
                "type": { "displayName": "Comment requirements" },
                "settings": { "scope": [{ "refName": "refs/heads/main" }] },
            }],
            "threads": { "7": [thread(4, "src/lib.rs", 12, REVIEWER, "Say why.")] },
        }));
        let azure = fake.repos();

        let status = azure.status(7).await.unwrap();
        assert_eq!(
            status.merge_wait().as_deref(),
            Some(crate::pulls::POLICY_REJECTED_WAIT)
        );
        let named: Vec<(&str, bool, bool)> = status
            .policies_unmet
            .iter()
            .map(|unmet| (unmet.rule.text.as_str(), unmet.person, unmet.comments))
            .collect();
        assert_eq!(
            named,
            vec![
                ("comments to be resolved", true, true),
                // The author's own approval doesn't count.
                ("1 of 2 approving reviews still needed", true, false),
                ("required reviewer `Quinn` to approve", true, false),
                ("build validation `CI` is still running", false, false),
                ("a work item linked to the pull request", true, false),
            ]
        );

        // The branch's rules require every conversation resolved, and the open thread is named
        // as one, with its link.
        let rules = azure.merge_rules("main").await;
        assert!(rules.conversations(), "{rules:?}");
        assert_eq!(rules.policies_error, None);
        let threads = azure.review_threads(7, false).await.unwrap();
        let unmet = rules.conversations_unmet(&threads.open);
        assert_eq!(unmet.len(), 1, "{unmet:?}");
        assert_eq!(unmet[0].text, "1 unresolved conversation");
        assert_eq!(
            threads.open[0].url.as_deref(),
            Some(format!("{}?discussionId=4", azure.azure.pull_request_url(7)).as_str())
        );
        assert_eq!(threads.open[0].location, "src/lib.rs:12");

        let ready = ReadyPullRequest {
            url: azure.azure.pull_request_url(7),
            number: 7,
            head: head.clone(),
            base: "main".into(),
            base_commit: "b".repeat(40),
            without_ci: None,
        };
        assert!(
            check(&azure, &ready, Duration::from_millis(300))
                .await
                .is_err(),
            "the boss merges while a conversation is open"
        );
        assert!(fake.lines("merges.jsonl").is_empty());
    }

    /// #4783: on Azure Repos, the reviewer policies that hold a pull request say how many
    /// approvals are missing, for which files and whose, and its pushes say who pushed last.
    /// Its author, the last pusher, the build service and who approved aren't named; a group
    /// is; and while a reviewer rejects it, no approval is asked for.
    #[tokio::test]
    async fn azures_reviewer_policies_say_whose_approval_is_missing() {
        let mut pr = active_pull_request(&"a".repeat(40));
        pr["title"] = json!("Keep the cart");
        pr["createdBy"] = json!({ "id": "author-id", "uniqueName": USER });
        let reviewer = |id: &str, shown: &str, vote: i64| {
            json!({ "id": id, "uniqueName": format!("{id}@example.com"), "displayName": shown,
                "vote": vote })
        };
        let mut group = reviewer("web", "[app]\\Web", 0);
        group["isContainer"] = json!(true);
        pr["reviewers"] = json!([
            { "id": "author-id", "uniqueName": USER, "vote": 10 },
            reviewer("rae", "Rae", 10),
            reviewer("quinn", "Quinn", 0),
            reviewer("pat", "Pat", 0),
            reviewer("build", "app Build Service (acme)", 0),
            group,
        ]);
        let mut minimum = policy("Minimum number of reviewers", None, true, "rejected");
        minimum["configuration"]["settings"] =
            json!({ "minimumApproverCount": 2, "blockLastPusherVote": true });
        let fake = FakeAz::new(json!({
            "user": USER,
            "prs": [pr],
            "policies": [minimum, policy("Build", Some("lint"), false, "rejected")],
            "iterations": { "7": [
                { "id": 1, "author": { "uniqueName": USER } },
                { "id": 2, "author": { "uniqueName": USER },
                  "push": { "pushedBy": { "uniqueName": "pat@example.com" } } },
            ] },
        }));
        let azure = fake.repos();
        let facts = azure.approval_facts(7).await.unwrap();
        assert_eq!(facts.pusher.as_deref(), Some("pat@example.com"));
        let people = |need: &ApprovalNeed| -> Vec<String> {
            let needed = need.needed(&facts, Default::default());
            assert_eq!(needed.title, "Keep the cart");
            needed.people.into_iter().map(|p| p.name).collect()
        };

        let status = azure.status(7).await.unwrap();
        assert!(status.policies_unmet[0].approval && !status.approved);
        let need = status.approval.expect("an approval is missing");
        // The author's own vote doesn't count.
        assert_eq!(need.approvals, Some(1));
        assert!(need.not_last_pusher && need.folders.is_empty());
        assert_eq!(people(&need), ["quinn@example.com", "[app]\\Web"]);
        assert_eq!(need.approved_by, ["rae@example.com"]);

        // A required reviewers policy names its own, for the files it is about.
        let mut required = policy("Required reviewers", None, true, "running");
        required["configuration"]["settings"] = json!({
            "requiredReviewerIds": ["quinn", "rae"], "filenamePatterns": ["/src/*"],
        });
        fake.change(|state| state["policies"] = json!([required]));
        let need = azure.status(7).await.unwrap().approval.unwrap();
        assert_eq!((need.approvals, need.not_last_pusher), (None, false));
        assert_eq!(need.folders, ["/src/*"]);
        assert_eq!(people(&need), ["quinn@example.com"]);

        fake.change(|state| state["prs"][0]["reviewers"][3]["vote"] = json!(-10));
        assert_eq!(azure.status(7).await.unwrap().approval, None);
        // Policies that ask for nobody else, or are met, need none, and a met one is an approval
        // while something else holds the pull request too.
        fake.change(|state| {
            state["prs"][0]["reviewers"][3]["vote"] = json!(0);
            state["policies"] = json!([policy("Comment requirements", None, true, "rejected")]);
        });
        let status = azure.status(7).await.unwrap();
        assert_eq!((status.approval, status.approved), (None, false));
        fake.change(|state| {
            state["policies"] = json!([
                policy("Minimum number of reviewers", None, true, "approved"),
                policy("Comment requirements", None, true, "rejected"),
            ]);
        });
        let status = azure.status(7).await.unwrap();
        assert_eq!((status.approval, status.approved), (None, true));
        // Without its pushes, who pushed last isn't known, and it says so.
        fake.change(|state| state["iterations"] = json!({}));
        let error = azure.approval_facts(7).await.unwrap_err();
        assert!(format!("{error:#}").contains("pushes"), "{error:#}");
    }

    /// #4783: before a message asks for it, the boss looks itself at an Azure Repos pull request
    /// that a worker says waits only for a required reviewer's approval, or that the owner names
    /// by its link, also from a fork. One from another branch or at another head, a draft, with
    /// conflicts or a comment open, or that a reviewer rejected isn't asked for. Looking only
    /// reads.
    #[tokio::test]
    async fn the_boss_looks_itself_at_an_azure_pull_request_before_a_message_asks_for_it() {
        use crate::pulls::approval_read::{Seen, Told, on_azure};

        const BRANCH: &str = "p2p/boss/1";
        let head = "a".repeat(40);
        let mut pr = active_pull_request(&head);
        pr["title"] = json!("Keep the cart");
        pr["createdBy"] = json!({ "id": "author-id", "uniqueName": USER });
        pr["reviewers"] = json!([{ "id": "quinn", "uniqueName": "quinn@example.com",
            "displayName": "Quinn", "vote": 0, "isRequired": true }]);
        let mut required = policy("Required reviewers", None, true, "running");
        required["configuration"]["settings"] =
            json!({ "requiredReviewerIds": ["quinn"], "filenamePatterns": ["/src/*"] });
        let fake = FakeAz::new(json!({
            "user": USER,
            "prs": [pr],
            "policies": [required],
            "iterations": { "7": [{ "id": 1, "author": { "uniqueName": USER } }] },
        }));
        let azure = fake.repos();
        let url = azure.azure.pull_request_url(7);
        let look = async |branch: &str, head: &str| {
            let told = Told {
                number: 7,
                url: &url,
                head: Some(head),
                branch: Some(branch),
                pusher: None,
                other_pushers: &[],
                boss_merges: true,
            };
            on_azure(&azure, told).await.unwrap()
        };
        let more = |seen: Seen| match seen {
            Seen::More(why) => why,
            other => panic!("{other:?}"),
        };

        let Seen::Needed(needed) = look(BRANCH, &head).await else {
            panic!("only an approval is missing");
        };
        assert_eq!((&*needed.title, &needed.url), ("Keep the cart", &url));
        assert_eq!(needed.folders, ["/src/*"]);
        let people: Vec<_> = needed.people.iter().map(|p| p.shown.as_deref()).collect();
        assert_eq!(people, [Some("Quinn")]);
        assert!(needed.boss_merges);

        // The owner may name one by its link alone: the boss looks at the commit it is at now,
        // also of one from a fork, whose status has no head.
        for fork in [Value::Null, json!({ "name": "refs/heads/cart" })] {
            fake.change(|state| state["prs"][0]["forkSource"] = fork);
            let told = Told {
                number: 7,
                url: &url,
                head: None,
                branch: None,
                pusher: None,
                other_pushers: &[],
                boss_merges: false,
            };
            let Seen::Needed(named) = on_azure(&azure, told).await.unwrap() else {
                panic!("only an approval is missing");
            };
            assert_eq!((&named.head, &named.people), (&head, &needed.people));
        }
        // A push to the fork during the look doesn't pass for the commit whose status was read.
        let pushed = "d".repeat(40);
        fake.change(|state| state["pushedAfterPolicies"] = json!(pushed));
        let told = Told {
            number: 7,
            url: &url,
            head: None,
            branch: None,
            pusher: None,
            other_pushers: &[],
            boss_merges: false,
        };
        let Seen::Needed(named) = on_azure(&azure, told).await.unwrap() else {
            panic!("only an approval was missing");
        };
        let now = fake.state()["prs"][0]["lastMergeSourceCommit"]["commitId"].clone();
        assert_eq!((&named.head, now), (&head, json!(pushed)));
        // A draft and one with conflicts say so: whose approval either still needs isn't read.
        for (key, value, why) in [
            ("isDraft", json!(true), "it is a draft"),
            ("mergeStatus", json!("conflicts"), "it has merge conflicts"),
        ] {
            fake.change(|state| {
                state["prs"][0] = active_pull_request(&head);
                state["prs"][0][key] = value;
            });
            assert_eq!(more(look(BRANCH, &head).await), why);
        }
        fake.change(|state| state["prs"] = json!([pr]));

        let other = more(look("p2p/boss/2", &head).await);
        assert!(other.contains("isn't the one its step opened"), "{other}");
        assert_eq!(look(BRANCH, &"c".repeat(40)).await, Seen::NotNow);
        fake.change(|state| {
            state["threads"] = json!({ "7": [thread(2, "README.md", 1, REVIEWER, "Say more.")] });
        });
        let open = more(look(BRANCH, &head).await);
        assert!(open.contains("comment on it is open"), "{open}");
        fake.change(|state| {
            state["threads"] = json!({});
            state["prs"][0]["reviewers"][0]["vote"] = json!(-10);
        });
        let rejected = more(look(BRANCH, &head).await);
        assert!(rejected.contains("asks for changes"), "{rejected}");
        fake.change(|state| {
            state["prs"][0]["reviewers"][0]["vote"] = json!(10);
            state["policies"][0]["status"] = json!("approved");
        });
        assert_eq!(look(BRANCH, &head).await, Seen::Approved);
        fake.change(|state| state["prs"][0]["status"] = json!("abandoned"));
        assert_eq!(look(BRANCH, &head).await, Seen::Closed);

        let reads = ["show", "list", "GET"].map(|read| json!(read));
        for call in fake.lines("calls.jsonl") {
            let args = call["args"].as_array().unwrap();
            assert!(args.iter().any(|arg| reads.contains(arg)), "{call}");
        }
    }

    /// Issue #2496: the boss completes an Azure Repos pull request with a merge type its
    /// target branch's merge strategy policy allows, a squash that keeps every commit's
    /// trailers here, without bypassing it; a policy that allows none it completes with is a
    /// refusal, not a bypass.
    #[tokio::test]
    async fn an_azure_pull_request_completes_with_the_merge_type_its_branch_policy_allows() {
        let head = "a".repeat(40);
        let mut pr = active_pull_request(&head);
        pr["title"] = json!("Read the rules");
        let long = format!(
            "Fix the parser\n\n{}\n\nCo-authored-by: Copilot <c@example.com>\nRefs: acme/app#12",
            "It reads every rule. ".repeat(8)
        );
        pr["commits"] = json!([
            {
                "commitId": "c".repeat(40),
                "comment": "Add the parser\n\nCo-authored-by: Copilot <c@example.com>\nAI-Model: gpt-5",
            },
            { "commitId": "d".repeat(40), "comment": long },
        ]);
        let strategy = |squash: bool| {
            json!([{
                "isBlocking": true,
                "isEnabled": true,
                "type": {
                    "id": "fa4e907d-c16b-4a4c-9dfa-4916e5d171ab",
                    "displayName": "Require a merge strategy",
                },
                "settings": {
                    "allowNoFastForward": false,
                    "allowSquash": squash,
                    "allowRebase": false,
                    "allowRebaseMerge": false,
                    "scope": [{ "refName": "refs/heads/main" }],
                },
            }])
        };
        let fake = FakeAz::new(json!({
            "user": USER,
            "prs": [pr],
            "policies": [],
            "branchPolicies": strategy(false),
        }));
        let azure = fake.repos();
        let ready = ReadyPullRequest {
            url: azure.azure.pull_request_url(7),
            number: 7,
            head: head.clone(),
            base: "main".into(),
            base_commit: "b".repeat(40),
            without_ci: None,
        };

        // A policy that allows no merge type is a refusal: nothing is completed.
        let error = azure
            .merge("acme/app/app", "7", &ready, &|| true, &|_| Ok(()))
            .await
            .expect_err("the boss completes a pull request its policy allows no merge type for");
        assert!(error.downcast_ref::<MergeRefusal>().is_some(), "{error:#}");
        assert!(
            format!("{error:#}").contains("merge strategy policy allows no merge type"),
            "{error:#}"
        );
        assert!(fake.lines("merges.jsonl").is_empty());

        // A squash-only policy: a squash, which keeps each trailer once.
        fake.change(|state| state["branchPolicies"] = strategy(true));
        // The target moved, but lastMergeTargetCommit still names the tested base.
        fake.change(|state| state["targetTip"] = json!("e".repeat(40)));
        let merged = azure.merge("acme/app/app", "7", &ready, &|| true, &|_| Ok(()));
        let Err(error) = merged.await else {
            panic!("completed on a different base commit");
        };
        let changed = error.downcast::<crate::pulls::BaseChanged>().unwrap().0;
        assert_eq!(changed.commit, "e".repeat(40));
        assert!(fake.lines("merges.jsonl").is_empty());
        fake.change(|state| state["targetTip"] = json!(ready.base_commit));
        // A setting made meanwhile keeps the merge with its owner (#4620).
        let kept = azure.merge("acme/app/app", "7", &ready, &|| false, &|_| Ok(()));
        assert_eq!(kept.await.unwrap(), crate::github::MergeStart::Kept);
        assert!(fake.lines("merges.jsonl").is_empty());
        azure
            .merge("acme/app/app", "7", &ready, &|| true, &|_| Ok(()))
            .await
            .unwrap();
        let merges = fake.lines("merges.jsonl");
        assert_eq!(merges.len(), 1, "{merges:?}");
        let options = &merges[0]["completionOptions"];
        assert_eq!(options["mergeStrategy"], "squash", "{}", merges[0]);
        assert!(merges[0]["bypassPolicy"].is_null(), "{}", merges[0]);
        let message = options["mergeCommitMessage"].as_str().unwrap();
        assert!(message.starts_with("Read the rules (#7)\n\n"), "{message}");
        // The long message Azure DevOps cut in its list was read whole, for its trailer.
        assert!(
            message.ends_with(
                "\n\nCo-authored-by: Copilot <c@example.com>\nAI-Model: gpt-5\nRefs: acme/app#12"
            ),
            "{message}"
        );
        assert_eq!(message.matches("Co-authored-by:").count(), 1, "{message}");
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
            base: "main".into(),
            base_commit: "b".repeat(40),
            without_ci: None,
        };
        match check(&azure, &ready, Duration::from_millis(300)).await {
            Ok(PlanMergeCheck::Ready(id, _)) => assert_eq!(id, "7"),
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
            Ok(PlanMergeCheck::WithoutCi(id, _)) => assert_eq!(id, "7"),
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

    /// git in `dir`, as the tests' committer; what it wrote, trimmed.
    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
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

    /// Writes `files` and removes `deleted` in the repository in `dir`, and commits them on the
    /// branch checked out: the commit.
    fn commit(dir: &Path, files: &[(&str, &str)], deleted: &[&str], message: &str) -> String {
        for (path, text) in files {
            std::fs::write(dir.join(path), text).unwrap();
        }
        git(dir, &["add", "-A"]);
        for path in deleted {
            git(dir, &["rm", "-q", path]);
        }
        git(dir, &["commit", "-qm", message]);
        git(dir, &["rev-parse", "HEAD"])
    }

    /// A local repository standing in for Azure Repos' acme/app/app: `main` at its base commit
    /// of `base`, and the step's branch at the signed work on it, of `signed` and without
    /// `deleted`. Its folder, the base commit and the signed one.
    fn origin(
        base: &[(&str, &str)],
        signed: &[(&str, &str)],
        deleted: &[&str],
    ) -> (tempfile::TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "--initial-branch=main"]);
        let main = commit(dir.path(), base, &[], "Base");
        git(dir.path(), &["checkout", "-q", "-b", "p2p/boss/1"]);
        let work = commit(dir.path(), signed, deleted, "Signed work");
        (dir, main, work)
    }

    /// Pull request 7 of the step's branch at `head`, merged with `base`, as Azure DevOps shows
    /// it.
    fn pull_request_at(head: &str, base: &str) -> Value {
        let mut pr = active_pull_request(head);
        pr["lastMergeTargetCommit"] = json!({ "commitId": base });
        pr["title"] = json!("Signed work");
        pr
    }

    /// Issue #1894: when the folder's agent doesn't bring a queued pull request up to date, the
    /// boss merges the base branch into its branch on Azure Repos as on GitHub: Azure DevOps
    /// makes the merge commit of the ready head and the base branch's tip with the account
    /// (its merges API, a preview), with the message the step's agent would give it, and the
    /// boss moves the branch to it only from the ready head (its refs API). Once the branch
    /// moved, it does nothing, and a merge that conflicts leaves the branch for the step's
    /// conflict round.
    #[tokio::test]
    async fn the_boss_merges_the_base_into_an_azure_pull_requests_branch_only_at_its_ready_head() {
        let (origin, main, signed) = origin(
            &[("README.md", "base\n")],
            &[("README.md", "valid signed work\n")],
            &[],
        );
        git(origin.path(), &["checkout", "-q", "main"]);
        let moved = commit(
            origin.path(),
            &[("from-main.txt", "main moved\n")],
            &[],
            "Main moved",
        );
        let fake = FakeAz::new(json!({
            "user": USER,
            "origin": origin.path().join(".git"),
            "prs": [pull_request_at(&signed, &main)],
        }));
        let azure = fake.repos();
        let ready = ReadyPullRequest {
            url: azure.azure.pull_request_url(7),
            number: 7,
            head: signed.clone(),
            base: "main".into(),
            base_commit: main.clone(),
            without_ci: None,
        };

        assert_eq!(
            azure.update_pull_branch(&ready).await.unwrap(),
            BranchUpdate::Updated
        );
        let head = git(origin.path(), &["rev-parse", "refs/heads/p2p/boss/1"]);
        assert_eq!(
            git(
                origin.path(),
                &["show", "-s", "--format=%P%n%s%n%an", &head]
            ),
            format!("{signed} {moved}\nMerge main into p2p/boss/1\n{USER}")
        );
        let updates = fake.lines("ref-updates.jsonl");
        assert_eq!(updates.len(), 1, "{updates:?}");
        assert_eq!(updates[0]["name"], "refs/heads/p2p/boss/1");
        assert_eq!(updates[0]["oldObjectId"], signed.as_str());
        assert_eq!(updates[0]["newObjectId"], head.as_str());
        // Azure DevOps merges the pull request again: its head and base are the new ones.
        let pr = azure.show(7).await.unwrap();
        assert_eq!(source_commit(&pr), Some(head.as_str()));
        assert_eq!(pr["lastMergeTargetCommit"]["commitId"], moved.as_str());

        // The branch moved from the ready head: nothing is merged.
        assert_eq!(
            azure.update_pull_branch(&ready).await.unwrap(),
            BranchUpdate::HeadMoved
        );
        assert_eq!(fake.lines("merge-commits.jsonl").len(), 1);

        // Main changes the README too: the merge conflicts, and the branch stays where it is.
        commit(
            origin.path(),
            &[("README.md", "main's own README\n")],
            &[],
            "Main's README",
        );
        let ready = ReadyPullRequest {
            head: head.clone(),
            ..ready
        };
        assert_eq!(
            azure.update_pull_branch(&ready).await.unwrap(),
            BranchUpdate::Conflict
        );
        assert_eq!(fake.lines("merge-commits.jsonl").len(), 2);
        assert_eq!(fake.lines("ref-updates.jsonl").len(), 1);
        assert_eq!(
            git(origin.path(), &["rev-parse", "refs/heads/p2p/boss/1"]),
            head
        );
    }

    /// Issue #2300: before it merges, the boss reads the files an Azure Repos pull request
    /// changes at its ready head, as on GitHub: Azure DevOps' commit diff of the head since its
    /// common commit with the live base, a page of 100 at a time, a renamed
    /// file's old path too. Once the pull request's head moved, it reads none.
    #[tokio::test]
    async fn the_boss_reads_the_files_an_azure_pull_request_changes_a_page_at_a_time() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        git(dir, &["init", "-q", "--initial-branch=main"]);
        std::fs::create_dir_all(dir.join(".proofkin")).unwrap();
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        let conventions = "# Plan conventions\n\nEach change names its tests.\n";
        let base = [
            ("README.md", "base\n"),
            (".proofkin/plan-conventions.md", conventions),
        ];
        let main = commit(dir, &base, &[], "Base");
        git(dir, &["checkout", "-q", "-b", "p2p/boss/1"]);
        // The signed work edits the README, adds 120 notes and moves the plan conventions out
        // of `.proofkin/`: 122 changes, the move last.
        let notes: Vec<(String, String)> = (0..120)
            .map(|n| (format!("docs/note-{n:03}.md"), format!("note {n}\n")))
            .collect();
        let mut work: Vec<(&str, &str)> = notes
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        work.extend([
            ("README.md", "valid signed work\n"),
            ("docs/plan-conventions.md", conventions),
        ]);
        let moved_out = ".proofkin/plan-conventions.md";
        let head = commit(dir, &work, &[moved_out], "Signed work");
        let fake = FakeAz::new(json!({
            "user": USER,
            "origin": dir.join(".git"),
            "prs": [pull_request_at(&head, &main)],
        }));
        let azure = fake.repos();
        let ready = ReadyPullRequest {
            url: azure.azure.pull_request_url(7),
            number: 7,
            head: head.clone(),
            base: "main".into(),
            base_commit: main.clone(),
            without_ci: None,
        };

        let paths = azure.pull_request_paths(&ready).await.unwrap();
        assert_eq!(paths.len(), 123, "{paths:?}");
        assert_eq!(paths[0], "README.md");
        assert_eq!(paths[1], "docs/note-000.md");
        assert_eq!(&paths[121..], ["docs/plan-conventions.md", moved_out]);
        let pages: Vec<[Value; 4]> = fake
            .lines("invoked.jsonl")
            .iter()
            .filter(|call| call["resource"] == "diffs")
            .map(|call| {
                let query = &call["query"];
                ["baseVersion", "targetVersion", "$top", "$skip"].map(|key| query[key].clone())
            })
            .collect();
        let page = |skip: &str| [json!(main), json!(head), json!("100"), json!(skip)];
        assert_eq!(pages, [page("0"), page("100")]);

        // The target moves without a new build. Don't read the old diff for that head.
        git(dir, &["update-ref", "refs/heads/main", &head]);
        let moved = azure.pull_request_paths(&ready).await.unwrap_err();
        let target = moved.downcast::<crate::pulls::BaseChanged>().unwrap().0;
        assert_eq!(target.commit, head);
        assert_eq!(target.branch, "main");

        // The step's branch moved on: Azure DevOps reports another head, and nothing is read.
        commit(dir, &[("README.md", "more work\n")], &[], "More work");
        let moved = azure.pull_request_paths(&ready).await.unwrap_err();
        assert_eq!(
            format!("{moved:#}"),
            "the pull request's head changed on Azure DevOps"
        );
        let diffs = fake.lines("invoked.jsonl");
        assert_eq!(
            diffs
                .iter()
                .filter(|call| call["resource"] == "diffs")
                .count(),
            2
        );
    }

    /// Issue #1894: the boss follows and merges a pull request whose folder's agent is gone on
    /// Azure Repos as on GitHub: it waits while a blocking branch policy (its build validation)
    /// still evaluates it, naming it, and says how its CI stands; it leaves a failed build, an
    /// open review thread or a head without the signed work to a person; it says which build
    /// validation didn't run on the head, as no peer queues it again; and the pull request is
    /// ready to merge once its policies pass on a head that contains the signed work, as Azure
    /// DevOps compares them.
    #[tokio::test]
    async fn the_boss_follows_an_azure_pull_request_whose_agent_is_gone_until_it_can_merge_it() {
        use crate::protocol::Ci;
        async fn check(
            azure: &AzureRepos,
            signed: &str,
            seen: &mut UnattendedSeen,
        ) -> Result<UnattendedPull> {
            let pull = PullRef {
                number: 7,
                url: azure.azure.pull_request_url(7),
            };
            azure
                .check_unattended_pull(&pull, "p2p/boss/1", signed, seen)
                .await
        }
        let (origin, main, signed) = origin(
            &[("README.md", "base\n")],
            &[("README.md", "valid signed work\n")],
            &[],
        );
        let head = commit(
            origin.path(),
            &[("README.md", "valid reviewed work\n")],
            &[],
            "Review fix",
        );
        git(origin.path(), &["checkout", "-q", "main"]);
        let elsewhere = commit(
            origin.path(),
            &[("other.txt", "other\n")],
            &[],
            "Other work",
        );
        let fake = FakeAz::new(json!({
            "user": USER,
            "origin": origin.path().join(".git"),
            "prs": [pull_request_at(&head, &main)],
            "policies": [build("CI", "e-ci", "running", json!({ "buildId": 1 }))],
        }));
        let azure = fake.repos();
        let mut seen = UnattendedSeen::default();

        let waiting = match check(&azure, &signed, &mut seen).await.unwrap() {
            UnattendedPull::Waiting(why) => why,
            _ => panic!("the boss merges while the build runs"),
        };
        assert_eq!(
            waiting,
            "waiting for Azure DevOps' branch policies to pass: Build (CI)"
        );
        assert_eq!(seen.ci, Some(Ci::Pending));
        fake.change(|state| state["policies"][0]["status"] = json!("approved"));
        match check(&azure, &signed, &mut seen).await.unwrap() {
            UnattendedPull::Ready { id, ready } => {
                assert_eq!(id, "7");
                assert_eq!((ready.number, ready.head.as_str()), (7, head.as_str()));
                assert_eq!(ready.url, azure.azure.pull_request_url(7));
            }
            _ => panic!("the boss doesn't merge once the build passed"),
        }
        assert_eq!(seen.ci, Some(Ci::Passing));
        // Azure DevOps compared the signed work with the head.
        let compared: Vec<Value> = fake
            .lines("invoked.jsonl")
            .into_iter()
            .filter(|call| call["resource"] == "diffs")
            .map(|call| call["query"].clone())
            .collect();
        assert_eq!(compared.len(), 1, "{compared:?}");
        assert_eq!(compared[0]["baseVersion"], signed.as_str());
        assert_eq!(compared[0]["targetVersion"], head.as_str());
        // A head that doesn't contain the signed work isn't merged.
        let error = check(&azure, &elsewhere, &mut seen)
            .await
            .err()
            .expect("merged without the signed work");
        assert_eq!(
            format!("{error:#}"),
            "the branch no longer contains the signed work"
        );

        // A failed build, or an open review thread, needs a person.
        fake.change(|state| state["policies"][0]["status"] = json!("rejected"));
        let error = check(&azure, &signed, &mut seen)
            .await
            .err()
            .expect("merged on a failed build");
        assert_eq!(
            format!("{error:#}"),
            "failed build validations need to be fixed: Build (CI)"
        );
        assert_eq!(seen.ci, Some(Ci::Failing));
        // So does a branch policy that rejected it, such as a required reviewer's.
        fake.change(|state| {
            state["policies"][0]["status"] = json!("approved");
            let rejected = policy("Required reviewers", None, true, "rejected");
            state["policies"].as_array_mut().unwrap().push(rejected);
        });
        let error = check(&azure, &signed, &mut seen)
            .await
            .err()
            .expect("merged on a rejected policy");
        assert_eq!(
            format!("{error:#}"),
            "Azure DevOps' branch policies rejected the pull request: Required reviewers"
        );
        fake.change(|state| {
            state["policies"].as_array_mut().unwrap().pop();
            state["threads"] = json!({ "7": [thread(2, "README.md", 1, REVIEWER, "Say more.")] });
        });
        let error = check(&azure, &signed, &mut seen)
            .await
            .err()
            .expect("merged with an open thread");
        assert_eq!(
            format!("{error:#}"),
            "an open review thread needs to be resolved"
        );

        // A build whose result expired didn't run on the head: no peer queues it again.
        fake.change(|state| {
            state["threads"] = json!({});
            state["policies"][0]["context"]["isExpired"] = json!(true);
        });
        let waiting = match check(&azure, &signed, &mut seen).await.unwrap() {
            UnattendedPull::Waiting(why) => why,
            _ => panic!("the boss merges on an expired build"),
        };
        let short = &head[..7];
        assert_eq!(
            waiting,
            format!(
                "CI didn't start on `{short}`: Azure Pipelines didn't run its build validation \
                 `Build (CI)` (its last build's result expired); no peer follows the pull \
                 request to queue it again: queue it in Azure DevOps"
            )
        );
        assert_eq!(seen.ci, Some(Ci::NotStarted));

        fake.change(|state| state["prs"][0]["status"] = json!("completed"));
        let merged = check(&azure, &signed, &mut seen).await.unwrap();
        assert!(matches!(merged, UnattendedPull::Merged));
        assert!(fake.lines("merges.jsonl").is_empty());
    }

    /// Issue #1894: the boss reviews the threads a round declined on Azure Repos as on GitHub,
    /// with the repository's account: it reads the pull request, whether the round's failed
    /// `proofkin` status is the latest on its head, the declined threads, and its diff, which
    /// Azure DevOps doesn't give: the files its commit diff names, each one's text before and
    /// after (its items API), compared by git as `git diff` writes a diff. A decline it upholds
    /// gets its reply as Proofkin's own and is resolved; one to redo gets its reply as a
    /// reviewer's comment, and stays active. Once all are upheld, it sets the status to success.
    #[tokio::test]
    async fn the_boss_reviews_declined_threads_on_azure_repos_with_the_pull_requests_diff() {
        use crate::pulls::reviews::reply_body;
        let (origin, main, signed) = origin(
            &[("README.md", "base\n"), ("old.txt", "old\n")],
            &[("README.md", "valid signed work\n"), ("new.txt", "new\n")],
            &["old.txt"],
        );
        let declined = |id: u64| {
            let mut declined = thread(id, "README.md", 1, REVIEWER, "Review this line.");
            declined["comments"].as_array_mut().unwrap().push(json!({
                "id": 2,
                "parentCommentId": 1,
                "commentType": "text",
                "content": reply_body("Not changed: Reviewed."),
                "author": { "uniqueName": USER },
            }));
            declined
        };
        let fake = FakeAz::new(json!({
            "user": USER,
            "origin": origin.path().join(".git"),
            "prs": [pull_request_at(&signed, &main)],
            "threads": { "7": [declined(2), declined(3)] },
        }));
        let azure = fake.repos();
        let host: &dyn MergeHost = &azure;
        let failed = format!("{DECLINED_STATUS}\n\nThe round declined both threads.");
        azure
            .set_commit_status(&signed, CommitStatus::Failure, &failed)
            .await
            .unwrap();

        let pull = host
            .review_pull("acme/app/app", 7, "p2p/boss/1")
            .await
            .unwrap();
        assert_eq!(
            [
                pull.id.as_str(),
                pull.title.as_str(),
                pull.head.as_str(),
                pull.base.as_str()
            ],
            ["7", "Signed work", signed.as_str(), main.as_str()]
        );
        assert!(pull.decline_status);
        let threads = host.decline_threads("acme/app/app", &pull).await.unwrap();
        let replied: Vec<&str> = threads.replied.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(replied, ["7:2", "7:3"]);
        assert!(threads.replied[0].matches_decline("2/2"));
        assert!(threads.replied[1].matches_decline("3/2"));
        host.may_resolve("acme/app/app").await.unwrap();

        let diff = host.pull_diff("acme/app/app", 7, &pull).await.unwrap();
        for part in [
            "diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n\
             @@ -1 +1 @@\n-base\n+valid signed work\n",
            "diff --git a/new.txt b/new.txt\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+new\n",
            "diff --git a/old.txt b/old.txt\n--- a/old.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n",
        ] {
            assert!(diff.contains(part), "{diff}");
        }
        // Each file's text was read where it is: before the change, at the common commit.
        let read: Vec<Value> = fake
            .lines("invoked.jsonl")
            .into_iter()
            .filter(|call| call["resource"] == "items")
            .map(|call| {
                json!([
                    call["query"]["path"],
                    call["query"]["versionDescriptor.version"]
                ])
            })
            .collect();
        assert_eq!(read.len(), 4, "{read:?}");
        for (path, at) in [
            ("/README.md", &main),
            ("/README.md", &signed),
            ("/new.txt", &signed),
            ("/old.txt", &main),
        ] {
            assert!(read.contains(&json!([path, at])), "{read:?}");
        }

        for (thread, decision) in [
            ("7:2", DeclineDecision::Uphold),
            ("7:3", DeclineDecision::Redo),
        ] {
            let answer = DeclineAnswer {
                thread_id: thread.to_owned(),
                decision,
                reason: "The signed work handles it.".to_owned(),
            };
            host.answer_decline(&answer).await.unwrap();
        }
        let state = fake.state();
        let upheld = &state["threads"]["7"][0];
        assert_eq!(upheld["status"], "fixed");
        assert_eq!(
            upheld["comments"][2]["content"],
            reply_body("The boss agrees: The signed work handles it.")
        );
        let redone = &state["threads"]["7"][1];
        assert_eq!(redone["status"], "active");
        assert_eq!(
            redone["comments"][2]["content"],
            "The boss disagrees: The signed work handles it."
        );

        let cleared = "The boss reviewed and resolved the declined comments";
        host.clear_decline_status("acme/app/app", &signed, cleared)
            .await
            .unwrap();
        let statuses = &fake.state()["statuses"][signed.as_str()];
        assert_eq!(statuses[1]["state"], "succeeded");
        assert_eq!(statuses[1]["description"], cleared);
        assert!(!azure.decline_status(&signed).await.unwrap());
    }

    /// Issue #1894: the boss builds a merge queue batch on Azure Repos as on GitHub (#1174),
    /// with the account. Azure DevOps merges each pull request in queue order into its base
    /// branch's tip, as the pull request names it, each merge a commit on the one before (its
    /// merges API), named for the pull request and the batch branch; the boss then makes the
    /// batch branch at the last (its refs API), once a branch of that name left from before is
    /// gone. A pull request that conflicts with those before it makes no branch, and the batch
    /// says which one it is. Once the batch ends, its branch goes; one that isn't there is left
    /// alone, and no other branch is built or deleted as a batch's.
    #[tokio::test]
    async fn the_boss_builds_an_azure_batch_branch_from_main_with_each_pull_request_merged_in_order()
     {
        let (origin, main, signed) = origin(
            &[("README.md", "base\n")],
            &[("README.md", "valid signed work\n")],
            &[],
        );
        let dir = origin.path();
        git(dir, &["checkout", "-q", "-b", "p2p/other/5", &main]);
        let five = commit(dir, &[("five.txt", "the work of 5\n")], &[], "Five");
        git(dir, &["checkout", "-q", "-b", "p2p/other/9", &main]);
        let nine = commit(dir, &[("README.md", "the README of 9\n")], &[], "Nine");
        git(dir, &["checkout", "-q", "main"]);
        let branch = "proofkin/queue/3";
        git(dir, &["branch", branch, &main]);
        let fake = FakeAz::new(json!({
            "user": USER,
            "origin": dir.join(".git"),
            "prs": [pull_request_at(&signed, &main)],
        }));
        let azure = fake.repos();
        let host: &dyn MergeHost = &azure;
        let slug = "acme/app/app";
        let base = host.pull_base(slug, 7).await.unwrap();
        assert_eq!(base.branch, "main");
        assert_eq!(base.commit, main);
        assert_eq!(host.branch_head(slug, "main").await.unwrap(), main);

        let built = host
            .build_batch(slug, branch, &main, &[(5, &five), (7, &signed)], &|| Ok(()))
            .await
            .unwrap();
        let BatchBuild::Built(head) = built else {
            panic!("{built:?}");
        };
        let merge = |commit: &str| git(dir, &["show", "-s", "--format=%P%n%s%n%an", commit]);
        let first = git(dir, &["rev-parse", &format!("{head}^1")]);
        assert_eq!(
            merge(&first),
            format!("{main} {five}\nMerge pull request 5 into {branch}\n{USER}")
        );
        assert_eq!(
            merge(&head),
            format!("{first} {signed}\nMerge pull request 7 into {branch}\n{USER}")
        );
        assert_eq!(
            git(dir, &["show", &format!("{head}:five.txt")]),
            "the work of 5"
        );
        assert_eq!(
            git(dir, &["show", &format!("{head}:README.md")]),
            "valid signed work"
        );
        assert_eq!(host.branch_head(slug, branch).await.unwrap(), head);
        // The branch left from before went first, from where it was; then the boss made it.
        let name = format!("refs/heads/{branch}");
        let none = "0".repeat(40);
        let updates: Vec<Value> = fake
            .lines("ref-updates.jsonl")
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
                json!([name, main, none, "succeeded"]),
                json!([name, none, head, "succeeded"]),
            ]
        );

        // #7 conflicts with #9 before it: no branch is made, and the batch says which it is.
        let built = host
            .build_batch(
                slug,
                "proofkin/queue/4",
                &main,
                &[(5, &five), (9, &nine), (7, &signed)],
                &|| Ok(()),
            )
            .await
            .unwrap();
        assert_eq!(built, BatchBuild::Conflict(2));
        assert_eq!(
            git(dir, &["for-each-ref", "refs/heads/proofkin/queue/4"]),
            ""
        );
        assert_eq!(fake.lines("merge-commits.jsonl").len(), 5);

        // Once the batch ended, its branch goes; one that isn't there is left as it is.
        host.delete_batch_branch(slug, branch).await.unwrap();
        assert_eq!(git(dir, &["for-each-ref", "refs/heads/proofkin"]), "");
        host.delete_batch_branch(slug, branch).await.unwrap();
        assert_eq!(fake.lines("ref-updates.jsonl").len(), 3);
        // No other branch is built or deleted as a batch's.
        for other in ["p2p/other/5", "proofkin/queue/", "proofkin/queue/3/x"] {
            let error = host.delete_batch_branch(slug, other).await.unwrap_err();
            assert!(
                format!("{error:#}").contains("unexpected batch branch name"),
                "{error:#}"
            );
        }
        let error = host
            .build_batch(slug, "main", &main, &[(5, &five)], &|| Ok(()))
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("unexpected batch branch name"),
            "{error:#}"
        );
        assert_eq!(git(dir, &["rev-parse", "refs/heads/p2p/other/5"]), five);
        assert_eq!(fake.lines("ref-updates.jsonl").len(), 3);
        assert_eq!(fake.lines("merge-commits.jsonl").len(), 5);
    }

    /// A branch policy's configuration of `kind`, as `az repos policy list` lists it, named
    /// `name`, required or not, and for a build validation, the pipeline it runs.
    fn branch_policy(kind: &str, name: &str, pipeline: Option<u64>, blocking: bool) -> Value {
        let mut settings = json!({ "displayName": name });
        if let Some(pipeline) = pipeline {
            settings["buildDefinitionId"] = json!(pipeline);
        }
        json!({
            "isBlocking": blocking,
            "isEnabled": true,
            "isDeleted": false,
            "type": { "displayName": kind },
            "settings": settings,
        })
    }

    /// Issue #1894: Azure DevOps runs build validations only on pull requests, so the boss runs
    /// them on a merge queue batch branch itself, with the account: it reads the base branch's
    /// policies and queues a build of the pipeline of each required build validation, once, on
    /// the batch branch at its head (`az pipelines build queue`), then follows those builds
    /// (`az pipelines build show`). CI on the batch is pending while one runs, failed once one
    /// failed or was canceled, and passed once each succeeded, partly too, as a build validation
    /// passes then; a build that didn't build the batch's head isn't its CI. Optional and
    /// disabled build validations, and other policies, aren't run. Without a required build
    /// validation, or once Azure Pipelines refuses to queue a build, CI doesn't run on batch
    /// branches, and the boss says why; whether it runs there is read from the default branch's
    /// policies.
    #[tokio::test]
    async fn the_boss_runs_the_required_build_validations_of_main_on_an_azure_batch_branch() {
        let (origin, main, signed) = origin(
            &[("README.md", "base\n")],
            &[("README.md", "valid signed work\n")],
            &[],
        );
        let dir = origin.path();
        let (slug, branch) = ("acme/app/app", "proofkin/queue/1");
        git(dir, &["branch", branch, &signed]);
        let mut disabled = branch_policy("Build", "nightly", Some(14), true);
        disabled["isEnabled"] = json!(false);
        let fake = FakeAz::new(json!({
            "user": USER,
            "origin": dir.join(".git"),
            "prs": [],
            "definitions": [
                { "id": 12, "name": "app-ci" },
                { "id": 13, "name": "app-lint" },
                { "id": 14, "name": "app-nightly" },
            ],
            "branchPolicies": [
                branch_policy("Build", "CI", Some(12), true),
                // The same pipeline again: it runs once.
                branch_policy("Build", "CI on docs", Some(12), true),
                branch_policy("Build", "lint", Some(13), false),
                disabled,
                branch_policy("Required reviewers", "leads", None, true),
            ],
            "buildRunsFor": 1,
        }));
        let azure = fake.repos();
        let host: &dyn MergeHost = &azure;

        assert_eq!(host.batch_trigger_missing(slug).await.unwrap(), None);
        let ci = host
            .start_batch_ci(slug, "main", branch, &signed)
            .await
            .unwrap();
        let BatchCi::Queued(builds) = &ci else {
            panic!("{ci:?}");
        };
        let names: Vec<&str> = builds.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["Build (CI)"]);
        assert_eq!(
            fake.lines("queued-builds.jsonl"),
            [json!({
                "id": builds[0].1.get(),
                "definition": 12,
                "branch": "refs/heads/proofkin/queue/1",
                "commit": signed,
            })]
        );
        let listed: Vec<Value> = fake
            .lines("calls.jsonl")
            .into_iter()
            .filter(|call| {
                call["args"].as_array().is_some_and(|args| {
                    args.starts_with(&[json!("repos"), json!("policy"), json!("list")])
                })
            })
            .map(|call| call["args"].clone())
            .collect();
        assert!(
            listed.len() == 2
                && listed.iter().all(|args| args
                    .as_array()
                    .unwrap()
                    .contains(&json!("--branch=refs/heads/main"))),
            "{listed:?}"
        );
        // Its build runs, then passes.
        assert_eq!(
            host.batch_checks(slug, branch, &signed, &ci).await.unwrap(),
            ChecksVerdict::Pending
        );
        assert_eq!(
            host.batch_checks(slug, branch, &signed, &ci).await.unwrap(),
            ChecksVerdict::Passed
        );
        // A partial success passes, as it passes a build validation; a canceled build fails.
        let id = builds[0].1.to_string();
        let canceled = ChecksVerdict::Failed("Build (CI)".into());
        for (result, verdict) in [
            ("partiallySucceeded", ChecksVerdict::Passed),
            ("canceled", canceled),
        ] {
            fake.change(|state| state["pipelines"][id.as_str()]["show"]["result"] = json!(result));
            assert_eq!(
                host.batch_checks(slug, branch, &signed, &ci).await.unwrap(),
                verdict,
                "{result}"
            );
        }
        // A build of another head isn't the batch's CI, nor is CI the boss didn't queue.
        let error = host
            .batch_checks(slug, branch, &main, &ci)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains(&format!(
                "didn't confirm that build {} of `Build (CI)` built the batch branch's head",
                builds[0].1
            )),
            "{error:#}"
        );
        let pushed = BatchCi::Pushed;
        let not_queued = host.batch_checks(slug, branch, &signed, &pushed).await;
        assert!(not_queued.is_err(), "{not_queued:?}");

        // Its build fails on a batch with the signed work in it: so does CI on the batch.
        fake.change(|state| state["buildFailsWith"] = json!([signed]));
        let ci = host
            .start_batch_ci(slug, "main", branch, &signed)
            .await
            .unwrap();
        assert_eq!(
            host.batch_checks(slug, branch, &signed, &ci).await.unwrap(),
            ChecksVerdict::Pending
        );
        assert_eq!(
            host.batch_checks(slug, branch, &signed, &ci).await.unwrap(),
            ChecksVerdict::Failed("Build (CI)".into())
        );

        // Azure Pipelines refuses to queue it: CI doesn't run on batch branches, as it says.
        fake.change(|state| state["queueRefused"] = json!(true));
        let ci = host
            .start_batch_ci(slug, "main", branch, &signed)
            .await
            .unwrap();
        let BatchCi::Missing(why) = &ci else {
            panic!("{ci:?}");
        };
        assert!(
            why.starts_with(
                "CI doesn't run on batch branches: the boss couldn't queue `Build (CI)` on one: \
                 az pipelines build queue failed: ERROR: TF215106: Access denied."
            ) && why.contains("needs Queue builds permissions for build pipeline 12"),
            "{why}"
        );

        // Without a required build validation, CI doesn't run on batch branches: the boss says
        // what to add, for the base branch and, as the trigger, for the default branch.
        fake.change(|state| {
            state["branchPolicies"] = json!([branch_policy("Build", "lint", Some(13), false)]);
        });
        let missing = "CI doesn't run on batch branches: main has no required build validation \
                       policy, whose pipeline the boss would run on them";
        assert_eq!(
            host.batch_trigger_missing(slug).await.unwrap().as_deref(),
            Some(missing)
        );
        assert_eq!(
            host.start_batch_ci(slug, "main", branch, &signed)
                .await
                .unwrap(),
            BatchCi::Missing(missing.into())
        );
        // A required build validation that names no pipeline can't be run there.
        fake.change(|state| {
            state["branchPolicies"] = json!([branch_policy("Build", "CI", None, true)]);
        });
        let error = host
            .start_batch_ci(slug, "main", branch, &signed)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}")
                .contains("Azure DevOps didn't say which pipeline `Build (CI)` runs"),
            "{error:#}"
        );
        assert_eq!(fake.lines("queued-builds.jsonl").len(), 2);
    }
}
