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
//! and az's own parsing would change it. Azure Pipelines come in part 3: until then a
//! repository on Azure Repos counts as one without CI, and the folder's checks decide (#1153).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::Profile;
use crate::github::{CloneUpdate, GithubCredentials, MergeRefusal, PlanMergeCheck, Repo, TaskBase};
use crate::protocol::ReadyPullRequest;
use crate::pulls::ci::CheckLimits;
use crate::pulls::reviews::{HostComment, HostThread};
use crate::pulls::{
    Asked, ChecksWait, CommitStatus, Conflict, MergeHost, Opened, PullHead, PullRequestAsk,
    ReviewThreads, Status,
};
use crate::repo_account::{AzureRepo, Cli, OsCredentialStore, RepoAccount, RepoAccounts};

/// The Azure DevOps REST API version of the calls through `az devops invoke`.
const API_VERSION: &str = "7.1";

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
        let what: Vec<&str> = args
            .iter()
            .take_while(|arg| !arg.starts_with('-'))
            .copied()
            .collect();
        let mut cmd = self.cli.command(args);
        cmd.envs(self.account.az_env(&self.token));
        let out = tokio::time::timeout(AZ_TIMEOUT, self.cli.run(&mut cmd))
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

    /// Calls Azure DevOps' Git REST API on `resource` (`az devops invoke`), at `route` (the
    /// project and repository are added), with `body` in a file.
    async fn invoke(
        &self,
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
            "git",
            "--resource",
            resource,
            "--api-version",
            API_VERSION,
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
        args.push(format!("repositoryId={}", self.azure.repository));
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

    /// State and mergeability of pull request `number`. Azure Pipelines come in part 3:
    /// until then no check counts as started on its head. An active pull request Azure DevOps
    /// could merge waits while its blocking branch policies haven't all passed.
    pub async fn status(&self, number: u64) -> Result<Status> {
        let status = status_of(&self.show(number).await?, number);
        if status.state != "OPEN" || status.merge_state.as_deref() != Some("CLEAN") {
            return Ok(status);
        }
        Ok(held_by(status, &self.policies(number).await?))
    }

    /// How the blocking branch policies of pull request `number` stand.
    async fn policies(&self, number: u64) -> Result<Policies> {
        let id = format!("--id={number}");
        let evaluations = self
            .az(&[
                "repos",
                "pr",
                "policy",
                "list",
                &id,
                &self.organization(),
                "--output",
                "json",
            ])
            .await?;
        policies_of(&evaluations)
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

    pub async fn request_reviewer(&self, number: u64, login: &str) -> Result<()> {
        let id = format!("--id={number}");
        let reviewer = format!("--reviewers={login}");
        self.az(&[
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
        .await
        .map(drop)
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
    /// it: it is ready only once they all pass, and never once one rejected it. It merges
    /// only on the checks its folder's agent ran without CI (#1153): Azure Pipelines come in
    /// part 3, so no CI check of its can be stuck in progress (#1623). Strict, it is behind
    /// when its base branch moved on from the commit those checks ran on.
    async fn check_ready(
        &self,
        _host: &str,
        _slug: &str,
        branch: &str,
        ready: &ReadyPullRequest,
        wait: ChecksWait,
        strict: bool,
        _stuck: Option<&CheckLimits>,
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
            .map(|git| git.base.clone())
            .context(
                "Proofkin doesn't follow Azure Pipelines yet: the boss merges a pull request on \
                 Azure Repos only on the checks its folder's agent ran without CI",
            )?;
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
                    match self.policies(ready.number).await? {
                        Policies::Rejected(names) => bail!(
                            "Azure DevOps' branch policies rejected the pull request: {}",
                            names.join(", ")
                        ),
                        Policies::Pending(names) => pending = Some(names),
                        Policies::Passed => {
                            if strict {
                                let base = branch_of(&pr["targetRefName"]).context(
                                    "Azure DevOps didn't report the pull request's base branch",
                                )?;
                                if self.branch_head(base).await? != checked_base {
                                    return Ok(PlanMergeCheck::Behind {
                                        base: base.to_owned(),
                                    });
                                }
                            }
                            return Ok(PlanMergeCheck::WithoutCi(ready.number.to_string()));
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

/// Files az reads what Proofkin writes from, in a folder of their own that goes when dropped.
struct AzFiles {
    dir: PathBuf,
}

impl AzFiles {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("proofkin-az-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("creating {} for the Azure CLI", dir.display()))?;
        Ok(Self { dir })
    }

    fn write(&self, name: &str, text: &str) -> Result<PathBuf> {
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
        own_status: None,
        ci_started: false,
    }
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
        if config["isBlocking"].as_bool() == Some(false)
            || config["isEnabled"].as_bool() == Some(false)
            || config["isDeleted"].as_bool() == Some(true)
        {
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

/// A branch policy's name, as the boss's words give it: its kind ("Build", "Required
/// reviewers"), and the name its configuration gives it, if any.
fn policy_name(config: &Value) -> String {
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
/// policies haven't all passed.
fn held_by(mut status: Status, policies: &Policies) -> Status {
    match policies {
        Policies::Passed => {}
        Policies::Pending(_) => status.merge_state = Some(POLICIES_PENDING.to_owned()),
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
        // No Azure Pipelines yet: the step waits for checks, as in a repository without CI.
        assert_eq!(
            status_of(&pr, 7).merge_wait(),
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
            status.merge_wait(),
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
            status.merge_wait(),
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

        // Built again, the build passes while the boss waits: it merges then, at the head.
        fake.change(|state| {
            state["policies"][1]["status"] = json!("running");
            let listed = state["policyLists"].as_u64().unwrap();
            state["policiesPassAfter"] = json!(listed + 2);
        });
        let checked = check(&azure, &ready, Duration::from_secs(120)).await;
        assert!(
            matches!(&checked, Ok(PlanMergeCheck::WithoutCi(id)) if id == "7"),
            "{:#}",
            checked.err().unwrap()
        );
        assert_eq!(
            fake.state()["policyLists"],
            fake.state()["policiesPassAfter"],
            "the boss asked again until the build passed"
        );
        // The step reports it ready then, on its own checks until Azure Pipelines are followed.
        let status = azure.status(7).await.unwrap();
        assert_eq!(status.merge_wait(), Some(crate::pulls::CHECKS_TO_START));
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
}
