//! The actions on connected repositories (see [`super`]): commenting on a GitHub issue or an
//! Azure Boards work item ([`Comment`]), commenting on a pull request in a thread of its own
//! ([`Review`]), approving it on the head it drafted ([`Approve`]), and filing an issue or a
//! work item ([`File`]). Each acts with the account its repository is connected with, through
//! gh on GitHub and az on Azure DevOps, checked just before it acts (see
//! [`crate::repo_account::account_for`]): a repository its account reads as public gets
//! nothing. What it posts goes to az and gh in files, never on their command lines.
//!
//! An approval names the head it approves: one whose pull request moved since it was drafted
//! isn't made. One made on its own says so, as Proofkin's automatic approvals do (#1209, see
//! [`crate::pulls::peer_approve::AUTOMATED`]). On Azure Repos, it is the account's vote, with a
//! comment that carries the AI label.
//!
//! Undoing deletes a comment (a work item's, an issue's, a pull request thread's), withdraws
//! an approval (its vote reset on Azure Repos, its review dismissed on GitHub), deletes a filed
//! work item (to the project's recycle bin) and closes a filed issue, as not planned: GitHub
//! doesn't let an issue be deleted, nor a review once it is posted.

use std::time::Duration;

use serde_json::{Value, json};

use super::{
    Acting, Action, Change, Draft, Made, label, label_of, labeled, made_u64, not_for, on_of,
};
use crate::azure_repos::{AzFiles, az_json};
use crate::inbox::Ref;
use crate::inbox::actions::handlers::ActionKind;
use crate::inbox::actions::runs::{On, Proposal};
use crate::profile::Profile;
use crate::pulls::peer_approve::AUTOMATED;
use crate::repo_account::{
    AzureRepo, Cli, CredentialStore, RepoAccount, RepoAccounts, RepoHost, RepoRef, percent_encode,
};

/// The longest gh takes to answer.
const GH_TIMEOUT: Duration = Duration::from_secs(60);
/// The version of Azure DevOps' Git REST API, for a pull request's threads.
const GIT_VERSION: &str = "7.1";
/// The version of Azure Boards' work item tracking REST API, for a work item's comments and
/// its process's types, which it serves as a preview.
const WIT_VERSION: &str = "7.1-preview";
/// The category whose default work item type is a process's backlog type.
const REQUIREMENTS: &str = "Microsoft.RequirementCategory";

/// Comments on a GitHub issue, or an Azure Boards work item (see the module's documentation).
pub struct Comment;

/// Comments on a pull request in a thread of its own: a review on GitHub, a thread on Azure
/// Repos (see the module's documentation).
pub struct Review;

/// Approves a pull request on the head it drafted, in the owner's name (see the module's
/// documentation).
pub struct Approve;

/// Files an issue on GitHub, or a work item in Azure Boards (see the module's documentation).
pub struct File;

#[async_trait::async_trait]
impl Action for Comment {
    fn kind(&self) -> ActionKind {
        ActionKind::Comment
    }

    /// `{"repo", "issue"}` for a GitHub issue, `{"repo", "work_item"}` for a work item in the
    /// project of `repo`; with the label.
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String> {
        let label = label(acting.profile);
        let at = match on_of(proposal)? {
            On::Named {
                named: Ref::Issue { repo, number },
            } => {
                if host_of(repo) != RepoHost::Github {
                    return Err(not_for(proposal.action, proposal));
                }
                json!({ "repo": repo, "issue": number, "label": label })
            }
            On::Named {
                named: Ref::WorkItem { organization, id },
            } => {
                let repo = work_item_repo(proposal, organization.as_deref())?;
                json!({ "repo": repo, "work_item": id, "label": label })
            }
            _ => return Err(not_for(proposal.action, proposal)),
        };
        Ok(Draft {
            at,
            title: None,
            text: proposal.text.trim().to_owned(),
        })
    }

    async fn make(&self, acting: &Acting<'_>, change: &Change, _automatic: bool) -> Made {
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        let text = labeled(&label_of(acting.profile, change), &change.text);
        if let Some(number) = change.at_u64("issue") {
            let endpoint = format!("repos/{}/issues/{number}/comments", repository.repo.slug);
            let body = json!({ "body": text });
            return match repository.github("POST", &endpoint, Some(&body)).await {
                Ok(posted) => github_made(&posted, "comment", posted["id"].as_u64()),
                Err(why) => Made::Failed(why),
            };
        }
        let Some(id) = change.at_u64("work_item") else {
            return Made::Failed("it names no issue and no work item".to_owned());
        };
        let azure = match repository.azure() {
            Ok(azure) => azure,
            Err(why) => return Made::Failed(why),
        };
        let body = json!({ "text": html(&text) });
        let route = [("workItemId", id.to_string())];
        let posted = repository
            .invoke(&azure, "wit", "comments", &route, "POST", Some(&body))
            .await;
        match posted {
            Ok(posted) => Made::Done {
                link: Some(work_item_url(&azure, id)),
                made: posted["id"]
                    .as_u64()
                    .map_or(Value::Null, |comment| json!({ "comment": comment })),
            },
            Err(why) => Made::Failed(why),
        }
    }

    fn undoable(&self, _change: &Change, made: &Value) -> Result<(), String> {
        made_u64(made, "comment")
            .map(drop)
            .ok_or_else(|| "its host didn't say which comment it made".to_owned())
    }

    /// Deletes the comment, as its host lets its writer.
    async fn undo(&self, acting: &Acting<'_>, change: &Change, made: &Value) -> Made {
        let Some(comment) = made_u64(made, "comment") else {
            return Made::Failed("its host didn't say which comment it made".to_owned());
        };
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        let deleted = if change.at_u64("issue").is_some() {
            let slug = &repository.repo.slug;
            let endpoint = format!("repos/{slug}/issues/comments/{comment}");
            repository.github("DELETE", &endpoint, None).await
        } else if let Some(id) = change.at_u64("work_item") {
            match repository.azure() {
                Ok(azure) => {
                    let route = [
                        ("workItemId", id.to_string()),
                        ("commentId", comment.to_string()),
                    ];
                    repository
                        .invoke(&azure, "wit", "comments", &route, "DELETE", None)
                        .await
                }
                Err(why) => Err(why),
            }
        } else {
            Err("it names no issue and no work item".to_owned())
        };
        undone(deleted)
    }
}

#[async_trait::async_trait]
impl Action for Review {
    fn kind(&self) -> ActionKind {
        ActionKind::Review
    }

    /// `{"repo", "pull"}`, with the label.
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String> {
        let (repo, number) = pull_of(proposal)?;
        Ok(Draft {
            at: json!({ "repo": repo, "pull": number, "label": label(acting.profile) }),
            title: None,
            text: proposal.text.trim().to_owned(),
        })
    }

    async fn make(&self, acting: &Acting<'_>, change: &Change, _automatic: bool) -> Made {
        let Some(number) = change.at_u64("pull") else {
            return Made::Failed("it names no pull request".to_owned());
        };
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        let text = labeled(&label_of(acting.profile, change), &change.text);
        if repository.on_github() {
            let endpoint = format!("repos/{}/pulls/{number}/reviews", repository.repo.slug);
            let body = json!({ "event": "COMMENT", "body": text });
            return match repository.github("POST", &endpoint, Some(&body)).await {
                Ok(posted) => github_made(&posted, "review", posted["id"].as_u64()),
                Err(why) => Made::Failed(why),
            };
        }
        match repository.thread(number, &text, "active").await {
            Ok((azure, thread, comment)) => Made::Done {
                link: Some(azure.pull_request_url(number)),
                made: json!({ "thread": thread, "comment": comment }),
            },
            Err(why) => Made::Failed(why),
        }
    }

    fn undoable(&self, change: &Change, made: &Value) -> Result<(), String> {
        let on_github = change.at_str("repo").map(host_of) != Some(RepoHost::AzureRepos);
        if on_github {
            return Err("GitHub keeps a review once it is posted: it can't be deleted".to_owned());
        }
        match (made_u64(made, "thread"), made_u64(made, "comment")) {
            (Some(_), Some(_)) => Ok(()),
            _ => Err("Azure DevOps didn't say which comment it made".to_owned()),
        }
    }

    /// Deletes its comment in the pull request's thread, on Azure Repos.
    async fn undo(&self, acting: &Acting<'_>, change: &Change, made: &Value) -> Made {
        if let Err(why) = self.undoable(change, made) {
            return Made::Failed(why);
        }
        let Some(number) = change.at_u64("pull") else {
            return Made::Failed("it names no pull request".to_owned());
        };
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        undone(repository.delete_comment(number, made).await)
    }
}

#[async_trait::async_trait]
impl Action for Approve {
    fn kind(&self) -> ActionKind {
        ActionKind::Approve
    }

    /// `{"repo", "pull", "head"}`: the head it approves, as its host reports it now, of a pull
    /// request still open; with the label.
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String> {
        let (repo, number) = pull_of(proposal)?;
        let repository = Repository::named(acting, repo).await?;
        let head = repository.head(number).await?;
        Ok(Draft {
            at: json!({
                "repo": repo, "pull": number, "head": head, "label": label(acting.profile),
            }),
            title: None,
            text: proposal.text.trim().to_owned(),
        })
    }

    /// Approves the pull request once its head is still the one drafted: on GitHub, an APPROVE
    /// review of that head; on Azure Repos, a comment, then the account's vote.
    async fn make(&self, acting: &Acting<'_>, change: &Change, automatic: bool) -> Made {
        let (Some(number), Some(drafted)) = (change.at_u64("pull"), change.at_str("head")) else {
            return Made::Failed("it names no pull request and head".to_owned());
        };
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        match repository.head(number).await {
            Ok(head) if head.eq_ignore_ascii_case(drafted) => {}
            Ok(head) => {
                return Made::Failed(format!(
                    "the pull request changed since this approval was drafted: its head is {}, \
                     not {}, so nothing was approved",
                    short(&head),
                    short(drafted)
                ));
            }
            Err(why) => return Made::Failed(why),
        }
        let owner = crate::standin::owner_name(acting.profile);
        let words = if automatic {
            format!(
                "{AUTOMATED} {owner}, by their Inbox: no person signed this approval off.\n\n{}",
                change.text.trim()
            )
        } else {
            format!(
                "Approved by {owner}, who signed this approval off in their Inbox.\n\n{}",
                change.text.trim()
            )
        };
        let text = labeled(&label_of(acting.profile, change), &words);
        if repository.on_github() {
            let endpoint = format!("repos/{}/pulls/{number}/reviews", repository.repo.slug);
            let body = json!({ "event": "APPROVE", "commit_id": drafted, "body": text });
            return match repository.github("POST", &endpoint, Some(&body)).await {
                Ok(posted) => github_made(&posted, "review", posted["id"].as_u64()),
                Err(why) => Made::Failed(why),
            };
        }
        let (azure, thread, comment) = match repository.thread(number, &text, "closed").await {
            Ok(posted) => posted,
            Err(why) => return Made::Failed(why),
        };
        let posted = json!({ "thread": thread, "comment": comment });
        if let Err(why) = repository.vote(number, "approve").await {
            // Without the vote, its comment would say it approved.
            let _ = repository.delete_comment(number, &posted).await;
            return Made::Failed(why);
        }
        Made::Done {
            link: Some(azure.pull_request_url(number)),
            made: json!({ "vote": "approve", "thread": thread, "comment": comment }),
        }
    }

    fn undoable(&self, _change: &Change, made: &Value) -> Result<(), String> {
        if made_u64(made, "review").is_some() || made.get("vote").is_some() {
            return Ok(());
        }
        Err("its host didn't say which approval it made".to_owned())
    }

    /// Withdraws the approval: dismisses its review on GitHub, which needs the permission to
    /// dismiss reviews there; resets the account's vote on Azure Repos, and deletes its
    /// comment.
    async fn undo(&self, acting: &Acting<'_>, change: &Change, made: &Value) -> Made {
        let Some(number) = change.at_u64("pull") else {
            return Made::Failed("it names no pull request".to_owned());
        };
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        if let Some(review) = made_u64(made, "review") {
            let slug = &repository.repo.slug;
            let endpoint = format!("repos/{slug}/pulls/{number}/reviews/{review}/dismissals");
            let message = labeled(
                &label_of(acting.profile, change),
                "The approval is withdrawn.",
            );
            let body = json!({ "message": message, "event": "DISMISS" });
            return undone(repository.github("PUT", &endpoint, Some(&body)).await);
        }
        if let Err(why) = repository.vote(number, "reset").await {
            return Made::Failed(why);
        }
        undone(repository.delete_comment(number, made).await)
    }
}

#[async_trait::async_trait]
impl Action for File {
    fn kind(&self) -> ActionKind {
        ActionKind::File
    }

    /// `{"repo", "file"}`: `issue` on GitHub, `work-item` in the project of a repository on
    /// Azure Repos; with the label. It needs a title.
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String> {
        let On::Repository { repo } = on_of(proposal)? else {
            return Err(not_for(proposal.action, proposal));
        };
        let title = proposal.title.as_deref().map(str::trim).unwrap_or_default();
        if title.is_empty() {
            return Err("a work item or an issue to file needs a title".to_owned());
        }
        let filed = match host_of(repo) {
            RepoHost::Github => "issue",
            RepoHost::AzureRepos => "work-item",
        };
        Ok(Draft {
            at: json!({ "repo": repo, "file": filed, "label": label(acting.profile) }),
            title: Some(title.to_owned()),
            text: proposal.text.trim().to_owned(),
        })
    }

    async fn make(&self, acting: &Acting<'_>, change: &Change, _automatic: bool) -> Made {
        let Some(title) = change
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        else {
            return Made::Failed("it has no title".to_owned());
        };
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        let text = labeled(&label_of(acting.profile, change), &change.text);
        if repository.on_github() {
            let endpoint = format!("repos/{}/issues", repository.repo.slug);
            let body = json!({ "title": title, "body": text });
            return match repository.github("POST", &endpoint, Some(&body)).await {
                Ok(posted) => github_made(&posted, "issue", posted["number"].as_u64()),
                Err(why) => Made::Failed(why),
            };
        }
        match repository.work_item(title, &html(&text)).await {
            Ok((azure, id)) => Made::Done {
                link: Some(work_item_url(&azure, id)),
                made: json!({ "work_item": id }),
            },
            Err(why) => Made::Failed(why),
        }
    }

    fn undoable(&self, _change: &Change, made: &Value) -> Result<(), String> {
        if made_u64(made, "issue").is_some() || made_u64(made, "work_item").is_some() {
            return Ok(());
        }
        Err("its host didn't say what it filed".to_owned())
    }

    /// Closes the issue it filed, as not planned, on GitHub, which doesn't let it be deleted;
    /// deletes the work item it filed, to its project's recycle bin, in Azure Boards.
    async fn undo(&self, acting: &Acting<'_>, change: &Change, made: &Value) -> Made {
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        if let Some(number) = made_u64(made, "issue") {
            let endpoint = format!("repos/{}/issues/{number}", repository.repo.slug);
            let body = json!({ "state": "closed", "state_reason": "not_planned" });
            return undone(repository.github("PATCH", &endpoint, Some(&body)).await);
        }
        let Some(id) = made_u64(made, "work_item") else {
            return Made::Failed("its host didn't say what it filed".to_owned());
        };
        let deleted = match repository.azure() {
            Ok(azure) => {
                let (id, organization) = (
                    format!("--id={id}"),
                    format!("--organization={}", azure.organization_url()),
                );
                let args = [
                    "boards",
                    "work-item",
                    "delete",
                    &id,
                    "--yes",
                    &organization,
                    "--output",
                    "json",
                ];
                repository.az(&args).await
            }
            Err(why) => Err(why),
        };
        undone(deleted)
    }
}

/// A connected repository, with its account, checked just now: private, as it reads it. The
/// follows read what they follow with it too (see [`crate::inbox::actions::follows`]).
pub(in crate::inbox::actions) struct Repository {
    repo: RepoRef,
    account: RepoAccount,
    token: String,
    cli: Cli,
}

/// Why a call of [`Repository::github`] failed: in words, and GitHub's HTTP status, when gh
/// said it refused.
struct GithubRefused {
    why: String,
    status: Option<u16>,
}

/// Whether GitHub's refusal `why` is for one of its rate limits, which passes.
fn rate_limited(why: &str) -> bool {
    why.to_lowercase().contains("rate limit") || crate::github::secondary_rate_limit(why)
}

impl Repository {
    /// The repository `change` acts in, checked now (see [`Repository::named`]).
    async fn of(acting: &Acting<'_>, change: &Change) -> Result<Self, String> {
        let repo = change
            .at_str("repo")
            .or(change.repo.as_deref())
            .ok_or("it names no repository")?;
        Self::named(acting, repo).await
    }

    /// The connected repository `repo` (`host/slug`), with its account, once that account
    /// reached it just now and reads it as private; or why it doesn't act there.
    async fn named(acting: &Acting<'_>, repo: &str) -> Result<Self, String> {
        Self::reached(acting.profile, acting.gh, acting.az, acting.store, repo).await
    }

    /// The connected repository `repo` (`host/slug`) of `profile`, with its account, through
    /// `gh` or `az` and the tokens in `store`, once that account reached it just now and reads
    /// it as private; or why Proofkin doesn't act or read there.
    pub(in crate::inbox::actions) async fn reached(
        profile: &Profile,
        gh: &Cli,
        az: &Cli,
        store: &dyn CredentialStore,
        repo: &str,
    ) -> Result<Self, String> {
        let repo = repo.trim();
        let accounts = RepoAccounts::load(&profile.dir).map_err(|e| format!("{e:#}"))?;
        let connected = accounts
            .accounts
            .iter()
            .find(|connected| connected.repo.to_string().eq_ignore_ascii_case(repo))
            .ok_or_else(|| format!("{repo} isn't connected, so Proofkin can't act there"))?;
        let cli = match connected.repo.host_kind() {
            RepoHost::Github => gh,
            RepoHost::AzureRepos => az,
        };
        let checked = crate::repo_account::account_for(&profile.dir, &connected.repo, store, cli)
            .await
            .map_err(|e| format!("{e:#}"))?;
        if !checked.reach.private {
            return Err(format!(
                "{repo} is public now: anyone can read it, and a handler acts only where people \
                 outside your organization can't read"
            ));
        }
        Ok(Self {
            repo: connected.repo.clone(),
            token: checked.token().to_owned(),
            account: checked.account,
            cli: cli.clone(),
        })
    }

    /// The repository, as Proofkin names it.
    pub(in crate::inbox::actions) fn repo(&self) -> &RepoRef {
        &self.repo
    }

    /// The token of its account.
    pub(in crate::inbox::actions) fn token(&self) -> &str {
        &self.token
    }

    /// The login or user its account acts as, when the account names one.
    pub(in crate::inbox::actions) fn login(&self) -> Option<&str> {
        match &self.account {
            RepoAccount::GhAuth { user } | RepoAccount::AzLogin { user } => Some(user),
            RepoAccount::GithubToken | RepoAccount::AzureToken => None,
        }
    }

    pub(in crate::inbox::actions) fn on_github(&self) -> bool {
        self.repo.host_kind() == RepoHost::Github
    }

    /// The repository on Azure Repos.
    pub(in crate::inbox::actions) fn azure(&self) -> Result<AzureRepo, String> {
        AzureRepo::of_linked(&self.repo.host, &self.repo.slug).map_err(|e| format!("{e:#}"))
    }

    /// GitHub's answer to `method endpoint`, with `body`, on the repository's host, with its
    /// account: its JSON, null when it answered nothing; or why it failed, in words.
    pub(in crate::inbox::actions) async fn github(
        &self,
        method: &str,
        endpoint: &str,
        body: Option<&Value>,
    ) -> Result<Value, String> {
        self.call_github(method, endpoint, body)
            .await
            .map_err(|refused| refused.why)
    }

    /// GitHub's answer to `GET endpoint`, as [`Repository::github`] reads it; or, as
    /// `Ok(Err(why))`, why GitHub won't give it to the account however often it is asked: it
    /// isn't there, or no longer is (HTTP 404 or 410), or the account may not read it (HTTP
    /// 403, but for a rate limit, which passes).
    pub(in crate::inbox::actions) async fn github_read(
        &self,
        endpoint: &str,
    ) -> Result<Result<Value, String>, String> {
        match self.call_github("GET", endpoint, None).await {
            Ok(answer) => Ok(Ok(answer)),
            Err(GithubRefused {
                why,
                status: Some(status @ (403 | 404 | 410)),
            }) if !rate_limited(&why) => Ok(Err(format!("{why} (HTTP {status})"))),
            Err(refused) => Err(refused.why),
        }
    }

    /// [`Repository::github`]'s call, which says GitHub's HTTP status when it refused.
    async fn call_github(
        &self,
        method: &str,
        endpoint: &str,
        body: Option<&Value>,
    ) -> Result<Value, GithubRefused> {
        let failed = |why: String| GithubRefused { why, status: None };
        let files = AzFiles::new().map_err(|e| failed(format!("{e:#}")))?;
        let input = match body {
            Some(body) => Some(
                files
                    .write("body.json", &body.to_string())
                    .map_err(|e| failed(format!("{e:#}")))?
                    .display()
                    .to_string(),
            ),
            None => None,
        };
        let host = self.repo.host.as_str();
        let mut args = vec!["api", "--hostname", host, "--method", method];
        if let Some(input) = &input {
            args.extend(["--input", input.as_str()]);
        }
        args.push(endpoint);
        let mut cmd = self.cli.command(&args);
        cmd.envs([
            ("GH_TOKEN", self.token.as_str()),
            ("GH_ENTERPRISE_TOKEN", self.token.as_str()),
            ("GH_HOST", host),
        ]);
        let out = tokio::time::timeout(GH_TIMEOUT, self.cli.run(&mut cmd))
            .await
            .map_err(|_| failed(format!("gh api {endpoint} didn't answer in a minute")))?
            .map_err(|e| failed(format!("{e:#}")))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let status = crate::repo_account::http_status(&stderr);
            let said = serde_json::from_slice::<Value>(&out.stdout)
                .ok()
                .and_then(|answer| answer["message"].as_str().map(str::to_owned))
                .unwrap_or_else(|| stderr.trim().to_owned());
            let said = crate::redact::redact(&said).0;
            let why = format!(
                "GitHub refused {method} {endpoint}: {}",
                crate::runs::one_line(&said)
            );
            return Err(GithubRefused { why, status });
        }
        if out.stdout.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&out.stdout).map_err(|e| {
            failed(format!(
                "GitHub's answer to {method} {endpoint} isn't JSON: {e}"
            ))
        })
    }

    /// az's answer to `args`, with the account.
    pub(in crate::inbox::actions) async fn az(&self, args: &[&str]) -> Result<Value, String> {
        az_json(&self.cli, &self.account, &self.token, args)
            .await
            .map_err(|e| format!("{e:#}"))
    }

    /// Azure DevOps' answer to `method` on `resource` of the REST API `area` at `route` (its
    /// project first, and its repository for Git's), with `body`, through `az devops invoke`.
    pub(in crate::inbox::actions) async fn invoke(
        &self,
        azure: &AzureRepo,
        area: &str,
        resource: &str,
        route: &[(&str, String)],
        method: &str,
        body: Option<&Value>,
    ) -> Result<Value, String> {
        let files = AzFiles::new().map_err(|e| format!("{e:#}"))?;
        let version = if area == "wit" {
            WIT_VERSION
        } else {
            GIT_VERSION
        };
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
        args.push(format!("--organization={}", azure.organization_url()));
        args.push("--route-parameters".to_owned());
        args.push(format!("project={}", azure.project));
        if area == "git" {
            args.push(format!("repositoryId={}", azure.repository));
        }
        args.extend(route.iter().map(|(name, value)| format!("{name}={value}")));
        if let Some(body) = body {
            let path = files
                .write("body.json", &body.to_string())
                .map_err(|e| format!("{e:#}"))?;
            args.push("--in-file".to_owned());
            args.push(path.display().to_string());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.az(&args).await
    }

    /// The head commit of pull request `number`, as its host reports it now, while it is open.
    async fn head(&self, number: u64) -> Result<String, String> {
        let (open, head) = if self.on_github() {
            let endpoint = format!("repos/{}/pulls/{number}", self.repo.slug);
            let pull = self.github("GET", &endpoint, None).await?;
            let head = pull["head"]["sha"].as_str().map(str::to_owned);
            (pull["state"].as_str() == Some("open"), head)
        } else {
            let azure = self.azure()?;
            let (id, organization) = (
                format!("--id={number}"),
                format!("--organization={}", azure.organization_url()),
            );
            let args = [
                "repos",
                "pr",
                "show",
                &id,
                &organization,
                "--output",
                "json",
            ];
            let pull = self.az(&args).await?;
            let named = pull["repository"]["name"].as_str();
            if named.is_some_and(|name| !name.eq_ignore_ascii_case(&azure.repository)) {
                return Err(format!(
                    "pull request {number} isn't in {}: it is in another repository",
                    self.repo
                ));
            }
            let head = pull["lastMergeSourceCommit"]["commitId"]
                .as_str()
                .map(str::to_owned);
            (pull["status"].as_str() == Some("active"), head)
        };
        if !open {
            return Err(format!(
                "pull request {}#{number} isn't open, so it isn't approved",
                self.repo
            ));
        }
        head.filter(|head| commit_ok(head))
            .ok_or_else(|| format!("its host didn't say the head of {}#{number}", self.repo))
    }

    /// Posts `text` in a thread of its own on pull request `number` on Azure Repos, `active`
    /// for a review to resolve or `closed` for a note: the repository, and the IDs of its
    /// thread and its comment.
    async fn thread(
        &self,
        number: u64,
        text: &str,
        status: &str,
    ) -> Result<(AzureRepo, u64, u64), String> {
        let azure = self.azure()?;
        let body = json!({
            "comments": [{ "parentCommentId": 0, "content": text, "commentType": "text" }],
            "status": status,
        });
        let route = [("pullRequestId", number.to_string())];
        let posted = self
            .invoke(
                &azure,
                "git",
                "pullRequestThreads",
                &route,
                "POST",
                Some(&body),
            )
            .await?;
        let thread = posted["id"].as_u64();
        let comment = posted["comments"][0]["id"].as_u64();
        match (thread, comment) {
            (Some(thread), Some(comment)) => Ok((azure, thread, comment)),
            _ => Err("Azure DevOps didn't say which thread it made".to_owned()),
        }
    }

    /// Deletes the comment `made` names (its `thread` and `comment`) on pull request `number`
    /// on Azure Repos.
    async fn delete_comment(&self, number: u64, made: &Value) -> Result<Value, String> {
        let (Some(thread), Some(comment)) = (made_u64(made, "thread"), made_u64(made, "comment"))
        else {
            return Err("Azure DevOps didn't say which comment it made".to_owned());
        };
        let azure = self.azure()?;
        let route = [
            ("pullRequestId", number.to_string()),
            ("threadId", thread.to_string()),
            ("commentId", comment.to_string()),
        ];
        self.invoke(
            &azure,
            "git",
            "pullRequestThreadComments",
            &route,
            "DELETE",
            None,
        )
        .await
    }

    /// Sets the account's vote on pull request `number` on Azure Repos: `approve`, or `reset`.
    async fn vote(&self, number: u64, vote: &str) -> Result<Value, String> {
        let azure = self.azure()?;
        let (id, vote, organization) = (
            format!("--id={number}"),
            format!("--vote={vote}"),
            format!("--organization={}", azure.organization_url()),
        );
        let args = [
            "repos",
            "pr",
            "set-vote",
            &id,
            &vote,
            &organization,
            "--output",
            "json",
        ];
        self.az(&args).await
    }

    /// Files a work item of its project's backlog type in Azure Boards, titled `title` and
    /// described by `description` (HTML): the repository, and the work item's ID.
    async fn work_item(&self, title: &str, description: &str) -> Result<(AzureRepo, u64), String> {
        let azure = self.azure()?;
        let route = [("category", REQUIREMENTS.to_owned())];
        let category = self
            .invoke(&azure, "wit", "workItemTypeCategories", &route, "GET", None)
            .await?;
        let kind = category["defaultWorkItemType"]["name"]
            .as_str()
            .map(str::trim)
            .filter(|kind| !kind.is_empty() && !kind.chars().any(char::is_control))
            .ok_or_else(|| format!("Azure Boards has no backlog type in {}", azure.project))?;
        let files = AzFiles::new().map_err(|e| format!("{e:#}"))?;
        let written = |name: &str, text: &str| {
            files
                .write(name, text)
                .map(|path| path.display().to_string())
                .map_err(|e| format!("{e:#}"))
        };
        let args = [
            "boards".to_owned(),
            "work-item".to_owned(),
            "create".to_owned(),
            format!("--type={kind}"),
            format!("--title=@{}", written("title.txt", title)?),
            format!(
                "--description=@{}",
                written("description.html", description)?
            ),
            format!("--organization={}", azure.organization_url()),
            format!("--project={}", azure.project),
            "--output".to_owned(),
            "json".to_owned(),
        ];
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let made = self.az(&args).await?;
        let id = made["id"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or("Azure Boards didn't say which work item it made")?;
        Ok((azure, id))
    }
}

/// The host of the repository `repo` (`host/slug`).
fn host_of(repo: &str) -> RepoHost {
    RepoHost::of_host(repo.split('/').next().unwrap_or_default())
}

/// The pull request `proposal` acts on: its repository and number.
fn pull_of(proposal: &Proposal) -> Result<(&str, u64), String> {
    match on_of(proposal)? {
        On::Named {
            named: Ref::PullRequest { repo, number },
        } => Ok((repo, *number)),
        _ => Err(not_for(proposal.action, proposal)),
    }
}

/// The repository on Azure Repos whose project the work item `proposal` acts on is in, in the
/// organization `organization`, if the work item names one.
fn work_item_repo<'a>(
    proposal: &'a Proposal,
    organization: Option<&str>,
) -> Result<&'a str, String> {
    let repo = proposal
        .repo
        .as_deref()
        .filter(|repo| host_of(repo) == RepoHost::AzureRepos)
        .ok_or("Proofkin doesn't know the project of the work item")?;
    let (host, slug) = repo.split_once('/').unwrap_or_default();
    let azure = AzureRepo::of_linked(host, slug).map_err(|e| format!("{e:#}"))?;
    if organization.is_some_and(|named| !named.eq_ignore_ascii_case(&azure.organization)) {
        return Err(format!(
            "the work item is in another organization than {repo}'s"
        ));
    }
    Ok(repo)
}

/// What GitHub's answer `posted` made: a link to it, and its ID at `key`, to undo it.
fn github_made(posted: &Value, key: &str, id: Option<u64>) -> Made {
    let made = id.map_or(Value::Null, |id| {
        let mut made = serde_json::Map::new();
        made.insert(key.to_owned(), Value::from(id));
        Value::Object(made)
    });
    Made::Done {
        link: posted["html_url"].as_str().map(str::to_owned),
        made,
    }
}

/// How an undo that `result` says ended.
fn undone(result: Result<Value, String>) -> Made {
    match result {
        Ok(_) => Made::done(None),
        Err(why) => Made::Failed(why),
    }
}

/// The web page of work item `id` in `azure`'s project.
fn work_item_url(azure: &AzureRepo, id: u64) -> String {
    format!(
        "{}/{}/_workitems/edit/{id}",
        azure.organization_url(),
        percent_encode(&azure.project)
    )
}

/// `text` as HTML, as Azure Boards keeps a comment and a description: its lines, escaped.
fn html(text: &str) -> String {
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    escaped.lines().collect::<Vec<_>>().join("<br>")
}

/// Whether `commit` is a commit's ID, as its host gives it.
fn commit_ok(commit: &str) -> bool {
    (4..=64).contains(&commit.len()) && commit.chars().all(|c| c.is_ascii_hexdigit())
}

/// The first 12 characters of a commit's ID.
fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}
