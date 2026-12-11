//! What Fix main first reads and changes on GitHub, through the GitHub CLI's REST API with the
//! profile's account: a repository's open `P0` issues, an issue's labels, whether an issue's
//! author can push, a workflow's runs on the default branch, a re-run of a run's failed jobs,
//! comments and labels.

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::github::GithubCredentials;
use crate::tracker::GhApi;

/// An issue as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OpenIssue {
    pub(super) number: u64,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) url: String,
    pub(super) labels: Vec<String>,
    pub(super) author: String,
    /// Its author is an app's bot, as a workflow's `GITHUB_TOKEN` is (`github-actions[bot]`).
    pub(super) bot: bool,
    pub(super) open: bool,
}

/// A GitHub Actions workflow run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Run {
    pub(super) id: u64,
    pub(super) workflow_id: u64,
    pub(super) workflow: String,
    pub(super) branch: String,
    pub(super) head_sha: String,
    pub(super) status: String,
    pub(super) conclusion: Option<String>,
    pub(super) attempt: u32,
    pub(super) url: String,
}

impl Run {
    pub(super) fn completed(&self) -> bool {
        self.status == "completed"
    }

    pub(super) fn passed(&self) -> bool {
        self.completed() && self.conclusion.as_deref() == Some("success")
    }

    /// It ended failing: its jobs failed, timed out or couldn't start (not cancelled).
    pub(super) fn failed(&self) -> bool {
        self.completed()
            && matches!(
                self.conclusion.as_deref(),
                Some("failure" | "timed_out" | "startup_failure")
            )
    }

    fn of(v: &Value) -> Option<Run> {
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        Some(Run {
            id: v["id"].as_u64()?,
            workflow_id: v["workflow_id"].as_u64().unwrap_or_default(),
            workflow: text("name"),
            branch: text("head_branch"),
            head_sha: text("head_sha"),
            status: text("status"),
            conclusion: v["conclusion"].as_str().map(str::to_owned),
            attempt: v["run_attempt"]
                .as_u64()
                .and_then(|a| u32::try_from(a).ok())
                .unwrap_or(1),
            url: text("html_url"),
        })
    }
}

/// GitHub's REST API with the profile's account.
pub(super) struct Github {
    api: GhApi,
    creds: GithubCredentials,
}

impl Github {
    pub(super) fn new(creds: GithubCredentials) -> Self {
        Self {
            api: GhApi::new(creds.clone()),
            creds,
        }
    }

    async fn get(&self, endpoint: &str) -> Result<Value> {
        self.api.rest("GET", endpoint, None).await
    }

    /// The open issues of `repo` labeled `P0`, pull requests left out.
    pub(super) async fn open_p0(&self, repo: &str) -> Result<Vec<OpenIssue>> {
        let listed = self
            .get(&format!(
                "repos/{repo}/issues?labels={}&state=open&per_page=100",
                super::P0
            ))
            .await?;
        let issues = listed
            .as_array()
            .context("GitHub didn't list the issues")?
            .iter()
            .filter(|issue| issue.get("pull_request").is_none_or(Value::is_null))
            .filter_map(issue_of)
            .filter(|issue| issue.open && super::has_label(&issue.labels, super::P0))
            .collect();
        Ok(issues)
    }

    /// Issue `number` of `repo`.
    pub(super) async fn issue(&self, repo: &str, number: u64) -> Result<OpenIssue> {
        let issue = self.get(&format!("repos/{repo}/issues/{number}")).await?;
        issue_of(&issue).with_context(|| format!("GitHub didn't give issue {repo}#{number}"))
    }

    /// Whether GitHub account `login` can push to `repo` (write, maintain or admin), as review
    /// threads check their authors.
    pub(super) async fn can_push(&self, repo: &str, login: &str) -> Result<bool> {
        self.creds.collaborator_can_write(repo, login).await
    }

    /// Workflow run `id` of `repo`.
    pub(super) async fn run(&self, repo: &str, id: u64) -> Result<Run> {
        let run = self.get(&format!("repos/{repo}/actions/runs/{id}")).await?;
        Run::of(&run).with_context(|| format!("GitHub didn't give run {id} of {repo}"))
    }

    /// Workflow run `id` of `repo`, or none when GitHub has no such run.
    pub(super) async fn run_if_any(&self, repo: &str, id: u64) -> Result<Option<Run>> {
        match self.run(repo, id).await {
            Ok(run) => Ok(Some(run)),
            Err(e) if format!("{e:#}").contains("(HTTP 404)") => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The completed runs of `run`'s workflow on its branch, newest first.
    pub(super) async fn runs_like(&self, repo: &str, run: &Run) -> Result<Vec<Run>> {
        let listed = self
            .get(&format!(
                "repos/{repo}/actions/workflows/{}/runs?branch={}&status=completed&per_page=50",
                run.workflow_id, run.branch
            ))
            .await?;
        let mut runs: Vec<Run> = listed["workflow_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Run::of)
            .filter(|other| other.branch == run.branch)
            .collect();
        runs.sort_by_key(|other| std::cmp::Reverse(other.id));
        Ok(runs)
    }

    /// Re-runs the failed jobs of run `id` of `repo` (`gh run rerun ID --failed`).
    pub(super) async fn rerun_failed(&self, repo: &str, id: u64) -> Result<()> {
        self.api
            .rest(
                "POST",
                &format!("repos/{repo}/actions/runs/{id}/rerun-failed-jobs"),
                None,
            )
            .await
            .map(drop)
    }

    /// Comments `body` on issue `number` of `repo`.
    pub(super) async fn comment(&self, repo: &str, number: u64, body: &str) -> Result<()> {
        self.api
            .rest(
                "POST",
                &format!("repos/{repo}/issues/{number}/comments"),
                Some(&json!({ "body": body })),
            )
            .await
            .map(drop)
    }

    /// Adds label `label` to issue `number` of `repo`.
    pub(super) async fn add_label(&self, repo: &str, number: u64, label: &str) -> Result<()> {
        self.api
            .rest(
                "POST",
                &format!("repos/{repo}/issues/{number}/labels"),
                Some(&json!({ "labels": [label] })),
            )
            .await
            .map(drop)
    }

    /// Removes label `label` from issue `number` of `repo`.
    pub(super) async fn remove_label(&self, repo: &str, number: u64, label: &str) -> Result<()> {
        self.api
            .rest(
                "DELETE",
                &format!("repos/{repo}/issues/{number}/labels/{label}"),
                None,
            )
            .await
            .map(drop)
    }

    /// The pull requests merged into `repo` after commit `from` up to commit `to`, oldest
    /// first, as their merge commits name them.
    pub(super) async fn merged_between(
        &self,
        repo: &str,
        from: &str,
        to: &str,
    ) -> Result<Vec<u64>> {
        let compared = self
            .get(&format!("repos/{repo}/compare/{from}...{to}?per_page=100"))
            .await?;
        let mut pulls = Vec::new();
        for commit in compared["commits"].as_array().into_iter().flatten() {
            let message = commit
                .pointer("/commit/message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(number) = merged_pull(message)
                && !pulls.contains(&number)
            {
                pulls.push(number);
            }
        }
        Ok(pulls)
    }
}

/// An issue as GitHub's REST API gives it.
fn issue_of(v: &Value) -> Option<OpenIssue> {
    let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
    let author = v
        .pointer("/user/login")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let bot =
        v.pointer("/user/type").and_then(Value::as_str) == Some("Bot") || author.ends_with("[bot]");
    Some(OpenIssue {
        number: v["number"].as_u64()?,
        title: text("title"),
        body: text("body"),
        url: text("html_url"),
        labels: v["labels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|label| label["name"].as_str().map(str::to_owned))
            .collect(),
        author,
        bot,
        open: v["state"].as_str() == Some("open"),
    })
}

/// The pull request a commit's message says it merged: `Merge pull request #12 from …`, or a
/// squash merge's first line that ends in `(#12)`.
fn merged_pull(message: &str) -> Option<u64> {
    let first = message.lines().next().unwrap_or_default().trim();
    let number = match first.strip_prefix("Merge pull request #") {
        Some(rest) => rest.split(|c: char| !c.is_ascii_digit()).next()?,
        None => first.strip_suffix(')')?.rsplit_once("(#")?.1,
    };
    number.parse().ok().filter(|n| *n > 0)
}
