//! What Fix main first reads and changes on GitHub, through the GitHub CLI's REST API with the
//! profile's account: a repository's open `P0` issues, an issue's labels and comments, whether
//! an issue's author can push, a workflow's runs on the default branch and a run's attempts,
//! whether one commit comes after another, the commit a pull request merged as, a re-run of a
//! run's failed jobs, comments, labels, and closing an issue; and, for the plan of a real break,
//! a run's jobs, their logs and its artifacts (see [`super::evidence`]), and whether what its
//! plan would wait for is a pull request.
//!
//! What an automatic release's repair needs too (#4743) is in functions over any
//! [`GitHub`](crate::release_publish::GitHub), so both find, open and re-run the same way.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::{Cancelled, P0};
use crate::github::GithubCredentials;
use crate::profile::Profile;
use crate::release_publish::GitHub;
use crate::repo_account::{Cli, RepoRef};
use crate::tracker::GhApi;

/// The most pages of an issue's comments read, 100 a page.
const COMMENT_PAGES: u32 = 10;

/// The most pages of an attempt's jobs read, 100 a page.
const JOB_PAGES: u32 = 10;

/// The most pages of a job's annotations read, 100 a page.
const ANNOTATION_PAGES: u32 = 10;

/// The completed push runs of a workflow read at a time, and the most pages of them: GitHub
/// lists at most 1,000 runs of a filtered search.
const PUSH_RUNS_PER_PAGE: usize = 20;
const PUSH_RUN_PAGES: u32 = 50;

/// An issue as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenIssue {
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) url: String,
    pub(crate) labels: Vec<String>,
    pub(crate) author: String,
    /// Its author is an app's bot, as a workflow's `GITHUB_TOKEN` is (`github-actions[bot]`).
    pub(crate) bot: bool,
    pub(crate) open: bool,
    /// Why it closed, such as `completed` or `not_planned`.
    pub(crate) state_reason: Option<String>,
}

/// A comment on an issue, as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Comment {
    pub(super) id: u64,
    pub(super) author: String,
    pub(super) body: String,
    /// When GitHub says it was posted, and last changed (Unix milliseconds): none when it
    /// doesn't say.
    pub(super) created_ms: Option<u64>,
    pub(super) updated_ms: Option<u64>,
}

/// A GitHub Actions workflow run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) id: u64,
    pub(crate) workflow_id: u64,
    pub(crate) workflow: String,
    /// What started it, such as `push` or `schedule`.
    pub(crate) event: String,
    pub(crate) branch: String,
    pub(crate) head_sha: String,
    pub(crate) status: String,
    pub(crate) conclusion: Option<String>,
    pub(crate) attempt: u32,
    pub(crate) url: String,
}

impl Run {
    pub(crate) fn completed(&self) -> bool {
        self.status == "completed"
    }

    /// It is queued or in progress, and ends by itself: not one that waits for a person to
    /// approve it (`waiting`).
    pub(super) fn unfinished(&self) -> bool {
        matches!(
            self.status.as_str(),
            "queued" | "in_progress" | "pending" | "requested"
        )
    }

    pub(super) fn cancelled(&self) -> bool {
        self.completed() && self.conclusion.as_deref() == Some("cancelled")
    }

    pub(crate) fn passed(&self) -> bool {
        self.completed() && self.conclusion.as_deref() == Some("success")
    }

    /// It ended failing: its jobs failed, timed out or couldn't start (not cancelled).
    pub(crate) fn failed(&self) -> bool {
        self.completed()
            && matches!(
                self.conclusion.as_deref(),
                Some("failure" | "timed_out" | "startup_failure")
            )
    }

    /// [`Run::failed`], or, with `cancelled`, cancelled too: its issue says GitHub cancelled a
    /// job of this attempt after it ran past its time limit (#3120).
    pub(super) fn ended_failing(&self, cancelled: bool) -> bool {
        self.failed() || (cancelled && self.cancelled())
    }

    pub(crate) fn of(v: &Value) -> Option<Run> {
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        Some(Run {
            id: v["id"].as_u64()?,
            workflow_id: v["workflow_id"].as_u64().unwrap_or_default(),
            workflow: text("name"),
            event: text("event"),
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

/// A job of a workflow run, as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Job {
    pub(crate) id: u64,
    pub(crate) name: String,
    pub(crate) conclusion: Option<String>,
}

impl Job {
    /// It failed or timed out: not one that passed, was skipped or cancelled.
    pub(crate) fn failed(&self) -> bool {
        matches!(
            self.conclusion.as_deref(),
            Some("failure" | "timed_out" | "startup_failure")
        )
    }

    pub(super) fn of(v: &Value) -> Option<Job> {
        Some(Job {
            id: v["id"].as_u64()?,
            name: v["name"].as_str().unwrap_or_default().to_owned(),
            conclusion: v["conclusion"].as_str().map(str::to_owned),
        })
    }
}

/// A job of one attempt of a workflow run, with its steps that failed, in order (see
/// [`super::timed_out`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AttemptJob {
    pub(super) job: Job,
    pub(super) failed_steps: Vec<FailedStep>,
    /// The id of its check run, which has its annotations.
    check_run: u64,
}

/// A step of an [`AttemptJob`] that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FailedStep {
    pub(super) name: String,
    /// GitHub's annotation on the job says it ran past its time limit: false until
    /// [`Github::mark_timed_out`] read them.
    pub(super) timed_out: bool,
}

impl AttemptJob {
    pub(super) fn of(v: &Value) -> Option<AttemptJob> {
        let failed_steps = v["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|step| matches!(step["conclusion"].as_str(), Some("failure" | "timed_out")))
            .map(|step| FailedStep {
                name: step["name"].as_str().unwrap_or_default().trim().to_owned(),
                timed_out: false,
            })
            .collect();
        let job = Job::of(v)?;
        let check_run = v["check_run_url"]
            .as_str()
            .and_then(|url| url.trim_end_matches('/').rsplit('/').next()?.parse().ok())
            .unwrap_or(job.id);
        Some(AttemptJob {
            job,
            failed_steps,
            check_run,
        })
    }
}

/// What GitHub did when asked to re-run a run's failed jobs (see [`rerun_once`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rerun {
    /// It re-runs them, as the run's next attempt.
    Started,
    /// It refused because the run is running again: another agent or a person re-ran it first
    /// (HTTP 403 "This workflow is already running").
    AlreadyRunning,
    /// It refused for good, and why, on one line: the failure stands (see [`refused`]).
    Refused(String),
}

/// Asks GitHub to re-run the failed jobs of `run` of `repo` (`gh run rerun ID --failed`), which
/// failed on its latest attempt: its next attempt says whether the failure was a flake. A failure
/// that isn't a definitive refusal (a server error, a rate limit, a timeout, no connection)
/// fails: the caller tries again, unless it finds the attempt GitHub started though its answer
/// was lost.
pub(crate) async fn rerun_once(api: &dyn GitHub, repo: &str, run: &Run) -> Result<Rerun> {
    let endpoint = format!("repos/{repo}/actions/runs/{}/rerun-failed-jobs", run.id);
    let Err(error) = api.rest("POST", &endpoint, None).await else {
        return Ok(Rerun::Started);
    };
    let said = format!("{error:#}");
    if already_running(&said) {
        Ok(Rerun::AlreadyRunning)
    } else if refused(&said) {
        Ok(Rerun::Refused(crate::runs::one_line(&said)))
    } else {
        Err(error.context(format!(
            "re-running the failed jobs of run {} (the next look tries again, unless that \
             attempt started)",
            run.id
        )))
    }
}

/// The attempt `run` of `repo`, as GitHub gives it at its latest attempt, failed on: its first
/// attempt that ended failing, none while none did. A later attempt is its re-run, whoever asked
/// for it. An attempt that ended cancelled ended failing too when its issue says GitHub cancelled
/// a job of that attempt after it ran past its time limit (`cancelled`, #3120): main's runs don't
/// cancel each other, but a person may have cancelled another attempt.
pub(crate) async fn failed_attempt(
    api: &dyn GitHub,
    repo: &str,
    run: &Run,
    cancelled: &[Cancelled],
) -> Result<Option<u32>> {
    let timed_out = |attempt: u32| cancelled.iter().any(|c| c.of_attempt(attempt));
    for attempt in 1..run.attempt {
        if self::attempt(api, repo, run.id, attempt)
            .await?
            .ended_failing(timed_out(attempt))
        {
            return Ok(Some(attempt));
        }
    }
    Ok(run
        .ended_failing(timed_out(run.attempt))
        .then_some(run.attempt))
}

/// Attempt `attempt` of workflow run `id` of `repo`.
async fn attempt(api: &dyn GitHub, repo: &str, id: u64, attempt: u32) -> Result<Run> {
    let endpoint = format!("repos/{repo}/actions/runs/{id}/attempts/{attempt}");
    Run::of(&api.rest("GET", &endpoint, None).await?)
        .with_context(|| format!("GitHub didn't give attempt {attempt} of run {id} of {repo}"))
}

/// Workflow run `id` of `repo`, or none when GitHub has no such run.
pub(crate) async fn run_if_any(api: &dyn GitHub, repo: &str, id: u64) -> Result<Option<Run>> {
    let endpoint = format!("repos/{repo}/actions/runs/{id}");
    match api.rest("GET", &endpoint, None).await {
        Ok(run) => Run::of(&run)
            .with_context(|| format!("GitHub didn't give run {id} of {repo}"))
            .map(Some),
        Err(e) if format!("{e:#}").contains("(HTTP 404)") => Ok(None),
        Err(e) => Err(e),
    }
}

/// The jobs of the latest attempt of run `id` of `repo`, from every page, and how many GitHub says
/// it has.
pub(crate) async fn jobs(api: &dyn GitHub, repo: &str, id: u64) -> Result<(Vec<Job>, u64)> {
    let first = format!("repos/{repo}/actions/runs/{id}/jobs?filter=latest&per_page=100");
    let mut endpoint = first.clone();
    let mut jobs: Vec<Job> = Vec::new();
    let mut page = 1;
    loop {
        let listed = api.rest("GET", &endpoint, None).await?;
        let rows = listed["jobs"]
            .as_array()
            .with_context(|| format!("GitHub didn't list the jobs of run {id} of {repo}"))?;
        jobs.extend(rows.iter().filter_map(Job::of));
        let total = listed["total_count"].as_u64().unwrap_or(jobs.len() as u64);
        if rows.len() < 100 || jobs.len() as u64 >= total {
            return Ok((jobs, total));
        }
        page += 1;
        endpoint = format!("{first}&page={page}");
    }
}

/// The open issues of `repo` labeled `P0` or `flaky`, pull requests left out.
pub(crate) async fn open_with(api: &dyn GitHub, repo: &str, label: &str) -> Result<Vec<OpenIssue>> {
    let path = format!("repos/{repo}/issues?labels={label}&state=open&per_page=100");
    let mut issues = Vec::new();
    for page in 1..=30 {
        let endpoint = if page == 1 {
            path.clone()
        } else {
            format!("{path}&page={page}")
        };
        let listed = api.rest("GET", &endpoint, None).await?;
        let rows = listed.as_array().context("GitHub didn't list the issues")?;
        issues.extend(
            rows.iter()
                .filter(|issue| issue.get("pull_request").is_none_or(Value::is_null))
                .filter_map(issue_of)
                .filter(|issue| issue.open && super::has_label(&issue.labels, label)),
        );
        if rows.len() < 100 {
            return Ok(issues);
        }
    }
    bail!("GitHub listed too many open {label} issues of {repo}")
}

/// Whether `number` of `repo` is a pull request, whatever its state, read with the account a plan
/// of `tracker`'s waits for it with. An issue isn't, nor is a number GitHub has nothing for.
pub(super) async fn is_pull(
    profile: &Profile,
    tracker: Option<&RepoRef>,
    repo: &str,
    number: u64,
) -> Result<bool> {
    let creds = crate::tracker::wait_credentials(profile, tracker, repo, &Cli::gh()).await?;
    let seen = crate::plan::waits::read_issue(&GhApi::new(creds), repo, number)
        .await
        .with_context(|| format!("reading whether {repo}#{number} is a pull request"))?;
    Ok(seen.is_some_and(|seen| seen.pull_request))
}

/// Issue `number` of `repo`.
pub(crate) async fn issue(api: &dyn GitHub, repo: &str, number: u64) -> Result<OpenIssue> {
    let endpoint = format!("repos/{repo}/issues/{number}");
    issue_of(&api.rest("GET", &endpoint, None).await?)
        .with_context(|| format!("GitHub didn't give issue {repo}#{number}"))
}

/// Opens an issue labeled `P0` in `repo`, which Fix main first takes at its next look as it does
/// one a workflow or a person opened.
pub(crate) async fn open_p0(
    api: &dyn GitHub,
    repo: &str,
    title: &str,
    body: &str,
) -> Result<OpenIssue> {
    let asked = json!({ "title": title, "body": body, "labels": [P0] });
    let endpoint = format!("repos/{repo}/issues");
    issue_of(&api.rest("POST", &endpoint, Some(asked)).await?)
        .with_context(|| format!("GitHub didn't give the issue it opened in {repo}"))
}

/// Whether the account `api` signs in with opened `issue`.
pub(crate) async fn is_mine(api: &dyn GitHub, issue: &OpenIssue) -> Result<bool> {
    let me = api.rest("GET", "user", None).await?;
    let login = me["login"]
        .as_str()
        .context("GitHub didn't say whose account this is")?;
    Ok(login.eq_ignore_ascii_case(&issue.author))
}

/// Whether commit `head` comes after commit `base` in `repo`'s history: GitHub compares them as
/// `ahead`. A commit GitHub doesn't have (HTTP 404) comes after none.
pub(crate) async fn comes_after(
    api: &dyn GitHub,
    repo: &str,
    base: &str,
    head: &str,
) -> Result<bool> {
    let endpoint = format!("repos/{repo}/compare/{base}...{head}?per_page=1");
    match api.rest("GET", &endpoint, None).await {
        Ok(compared) => Ok(compared["status"].as_str() == Some("ahead")),
        Err(e) if format!("{e:#}").contains("(HTTP 404)") => Ok(false),
        Err(e) => Err(e),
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

    /// The open issues of `repo` labeled `P0` or `flaky`, pull requests left out.
    pub(super) async fn open_with(&self, repo: &str, label: &str) -> Result<Vec<OpenIssue>> {
        open_with(&self.api, repo, label).await
    }

    /// Issue `number` of `repo`.
    pub(super) async fn issue(&self, repo: &str, number: u64) -> Result<OpenIssue> {
        issue(&self.api, repo, number).await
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

    /// [`failed_attempt`].
    pub(super) async fn failed_attempt(
        &self,
        repo: &str,
        run: &Run,
        cancelled: &[Cancelled],
    ) -> Result<Option<u32>> {
        failed_attempt(&self.api, repo, run, cancelled).await
    }

    /// Workflow run `id` of `repo`, or none when GitHub has no such run.
    pub(super) async fn run_if_any(&self, repo: &str, id: u64) -> Result<Option<Run>> {
        run_if_any(&self.api, repo, id).await
    }

    /// The completed runs of `run`'s workflow on its branch, newest first.
    pub(super) async fn runs_like(&self, repo: &str, run: &Run) -> Result<Vec<Run>> {
        self.list_runs_like(repo, run, "&status=completed").await
    }

    /// The runs of `run`'s workflow on its branch, whatever their status, newest first.
    pub(super) async fn all_runs_like(&self, repo: &str, run: &Run) -> Result<Vec<Run>> {
        self.list_runs_like(repo, run, "").await
    }

    async fn list_runs_like(&self, repo: &str, run: &Run, status: &str) -> Result<Vec<Run>> {
        let listed = self
            .get(&format!(
                "repos/{repo}/actions/workflows/{}/runs?branch={}{status}&per_page=50",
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

    /// The newest run of each workflow on the latest push, or, for a workflow a
    /// PR waits for, its latest completed push run even on a busy branch, where newer pushes
    /// can cancel the runs before them: a cancelled run doesn't count.
    pub(super) async fn push_runs(
        &self,
        repo: &str,
        branch: &str,
        waiting_for: Option<u64>,
    ) -> Result<Vec<Run>> {
        let filter = format!(
            "branch={}&event=push",
            crate::repo_account::percent_encode(branch)
        );
        let path = match waiting_for {
            Some(id) => format!(
                "repos/{repo}/actions/workflows/{id}/runs?{filter}&status=completed&per_page={PUSH_RUNS_PER_PAGE}"
            ),
            None => format!("repos/{repo}/actions/runs?{filter}&per_page=100"),
        };
        for page in 1..=PUSH_RUN_PAGES {
            let endpoint = if page == 1 {
                path.clone()
            } else {
                format!("{path}&page={page}")
            };
            let listed = self.get(&endpoint).await?;
            let rows = listed["workflow_runs"]
                .as_array()
                .context("GitHub didn't list the branch's push runs")?;
            let mut runs = rows
                .iter()
                .filter(|r| r["event"] == "push" && r["head_branch"] == branch)
                .map(|r| Run::of(r).context("GitHub didn't identify a push run"))
                .collect::<Result<Vec<_>>>()?;
            runs.sort_by_key(|run| std::cmp::Reverse(run.id));
            let Some(id) = waiting_for else {
                if let Some(head) = runs.first().map(|run| run.head_sha.clone()) {
                    let mut workflows = std::collections::BTreeSet::new();
                    runs.retain(|run| run.head_sha == head && workflows.insert(run.workflow_id));
                }
                return Ok(runs);
            };
            runs.retain(|run| run.workflow_id == id && run.completed() && !run.cancelled());
            runs.truncate(1);
            if !runs.is_empty() || rows.len() < PUSH_RUNS_PER_PAGE {
                return Ok(runs);
            }
        }
        Ok(Vec::new())
    }

    /// The newest completed push run of `workflow` on `branch`, a cancelled one too.
    pub(super) async fn last_push_run(
        &self,
        repo: &str,
        branch: &str,
        workflow: u64,
    ) -> Result<Option<Run>> {
        let branch_name = crate::repo_account::percent_encode(branch);
        let listed = self
            .get(&format!(
                "repos/{repo}/actions/workflows/{workflow}/runs?branch={branch_name}&event=push\
                 &status=completed&per_page={PUSH_RUNS_PER_PAGE}"
            ))
            .await?;
        let rows = listed["workflow_runs"]
            .as_array()
            .context("GitHub didn't list the branch's push runs")?;
        let runs = rows
            .iter()
            .filter(|r| r["event"] == "push" && r["head_branch"] == branch)
            .map(|r| Run::of(r).context("GitHub didn't identify a push run"))
            .collect::<Result<Vec<_>>>()?;
        Ok(runs
            .into_iter()
            .filter(|run| run.workflow_id == workflow && run.completed())
            .max_by_key(|run| run.id))
    }

    /// Whether commit `head` comes after commit `base` in `repo`'s history: GitHub compares them
    /// as `ahead`. A commit GitHub doesn't have (HTTP 404) comes after none.
    pub(super) async fn comes_after(&self, repo: &str, base: &str, head: &str) -> Result<bool> {
        comes_after(&self.api, repo, base, head).await
    }

    /// The commit pull request `number` of `repo` merged as: none if GitHub says it didn't.
    pub(super) async fn merged_as(&self, repo: &str, number: u64) -> Result<Option<String>> {
        crate::pulls::merge_commit(&self.api, repo, number).await
    }

    /// A stopped fix can leave its pull request open for review.
    pub(super) async fn open_or_merged(
        &self,
        repo: &str,
        pull: &crate::pulls::retry::PullRef,
    ) -> Result<bool> {
        Ok(pull.in_repo(&self.creds.host, repo)
            && !matches!(
                crate::pulls::pull_outcome(&self.api, repo, pull.number).await?,
                crate::pulls::PullOutcome::Closed(_)
            ))
    }

    /// Closes issue `number` of `repo` as completed.
    pub(super) async fn close_issue(&self, repo: &str, number: u64) -> Result<()> {
        self.api
            .rest(
                "PATCH",
                &format!("repos/{repo}/issues/{number}"),
                Some(&json!({ "state": "closed", "state_reason": "completed" })),
            )
            .await
            .map(drop)
    }

    /// Re-runs the failed jobs of `run` of `repo` (see [`rerun_once`]).
    pub(super) async fn rerun_once(&self, repo: &str, run: &Run) -> Result<Rerun> {
        rerun_once(&self.api, repo, run).await
    }

    /// The jobs of the latest attempt of run `id` of `repo`, from every page, and how many GitHub
    /// says it has.
    pub(super) async fn jobs(&self, repo: &str, id: u64) -> Result<(Vec<Job>, u64)> {
        jobs(&self.api, repo, id).await
    }

    /// The jobs of attempt `attempt` of run `id` of `repo`, all of them: none when GitHub has no
    /// such list, or one of more than [`JOB_PAGES`] pages.
    pub(super) async fn attempt_jobs(
        &self,
        repo: &str,
        id: u64,
        attempt: u32,
    ) -> Result<Option<Vec<AttemptJob>>> {
        let mut jobs = Vec::new();
        for page in 1..=JOB_PAGES {
            let endpoint = format!(
                "repos/{repo}/actions/runs/{id}/attempts/{attempt}/jobs?per_page=100&page={page}"
            );
            let listed = match self.get(&endpoint).await {
                Ok(listed) => listed,
                Err(e) if format!("{e:#}").contains("(HTTP 404)") => return Ok(None),
                Err(e) => return Err(e),
            };
            let rows = listed["jobs"].as_array().with_context(|| {
                format!("GitHub didn't list the jobs of attempt {attempt} of run {id} of {repo}")
            })?;
            jobs.extend(rows.iter().filter_map(AttemptJob::of));
            if rows.len() < 100 {
                return Ok(Some(jobs));
            }
        }
        Ok(None)
    }

    /// Marks each failed step of `job` of `repo` that GitHub's annotations on the job say ran past
    /// its time limit, as `scripts/evidence.py --what-failed` reads them. None when GitHub has no
    /// annotations.
    pub(super) async fn mark_timed_out(&self, repo: &str, job: &mut AttemptJob) -> Result<()> {
        let run = job.check_run;
        for page in 1..=ANNOTATION_PAGES {
            let endpoint =
                format!("repos/{repo}/check-runs/{run}/annotations?per_page=100&page={page}");
            let listed = match self.get(&endpoint).await {
                Ok(listed) => listed,
                Err(e) if format!("{e:#}").contains("(HTTP 404)") => return Ok(()),
                Err(e) => return Err(e),
            };
            let rows = listed.as_array().with_context(|| {
                format!("GitHub didn't list the annotations of check run {run} of {repo}")
            })?;
            for step in &mut job.failed_steps {
                step.timed_out |= rows
                    .iter()
                    .filter_map(|row| stopped_step(row["message"].as_str()?))
                    .any(|(name, _)| name == step.name);
            }
            if rows.len() < 100 || job.failed_steps.iter().all(|step| step.timed_out) {
                break;
            }
        }
        Ok(())
    }

    /// The failed steps' log of job `job` of `repo`, as a CI-fix round reads it, tried once
    /// (see [`crate::pulls::ci::failed_job_log`]).
    pub(super) async fn job_log(&self, repo: &str, job: u64) -> Result<crate::pulls::CiLog> {
        let target = format!("{}/{repo}", self.creds.host);
        crate::pulls::ci::failed_job_log(&self.creds, &target, job).await
    }

    /// The zip of artifact `name` of run `run` of `repo`, of at most `limit` bytes: none when
    /// the run has no such artifact.
    pub(super) async fn artifact_zip(
        &self,
        repo: &str,
        run: u64,
        name: &str,
        limit: u64,
    ) -> Result<Option<Vec<u8>>> {
        crate::pulls::ci::named_zip(&self.creds, repo, run, name, limit).await
    }

    /// Comments `body` on issue `number` of `repo`.
    pub(super) async fn comment(&self, repo: &str, number: u64, body: &str) -> Result<()> {
        self.post_comment(repo, number, body).await.map(drop)
    }

    /// Comments `body` on issue `number` of `repo`: the comment's id.
    pub(super) async fn post_comment(&self, repo: &str, number: u64, body: &str) -> Result<u64> {
        let posted = self
            .api
            .rest(
                "POST",
                &format!("repos/{repo}/issues/{number}/comments"),
                Some(&json!({ "body": body })),
            )
            .await?;
        posted["id"]
            .as_u64()
            .with_context(|| format!("GitHub didn't give the id of the comment on {repo}#{number}"))
    }

    /// Changes comment `id` of `repo`'s issues to `body`.
    pub(super) async fn edit_comment(&self, repo: &str, id: u64, body: &str) -> Result<()> {
        self.api
            .rest(
                "PATCH",
                &format!("repos/{repo}/issues/comments/{id}"),
                Some(&json!({ "body": body })),
            )
            .await
            .map(drop)
    }

    /// Deletes comment `id` of `repo`'s issues.
    pub(super) async fn delete_comment(&self, repo: &str, id: u64) -> Result<()> {
        self.api
            .rest(
                "DELETE",
                &format!("repos/{repo}/issues/comments/{id}"),
                None,
            )
            .await
            .map(drop)
    }

    /// The comments on issue `number` of `repo`, oldest first, all of them: an issue with more
    /// than [`COMMENT_PAGES`] pages of them fails, as one GitHub doesn't list fails.
    pub(super) async fn comments(&self, repo: &str, number: u64) -> Result<Vec<Comment>> {
        let mut comments = Vec::new();
        for page in 1..=COMMENT_PAGES {
            let listed = self
                .get(&format!(
                    "repos/{repo}/issues/{number}/comments?per_page=100&page={page}"
                ))
                .await?;
            let listed = listed
                .as_array()
                .with_context(|| format!("GitHub didn't list the comments on {repo}#{number}"))?;
            comments.extend(listed.iter().filter_map(comment_of));
            if listed.len() < 100 {
                comments.sort_by_key(|comment| comment.id);
                return Ok(comments);
            }
        }
        bail!(
            "{repo}#{number} has more than {} comments, and the boss reads that many at most",
            COMMENT_PAGES * 100
        )
    }

    /// The login of the account the comments are posted with.
    pub(super) fn login(&self) -> &str {
        &self.creds.user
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
        state_reason: v["state_reason"].as_str().map(str::to_owned),
    })
}

/// A comment as GitHub's REST API gives it.
fn comment_of(v: &Value) -> Option<Comment> {
    let at = |key: &str| {
        let at = chrono::DateTime::parse_from_rfc3339(v[key].as_str()?).ok()?;
        u64::try_from(at.timestamp_millis()).ok()
    };
    Some(Comment {
        id: v["id"].as_u64()?,
        author: v
            .pointer("/user/login")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        body: v["body"].as_str().unwrap_or_default().to_owned(),
        created_ms: at("created_at"),
        updated_ms: at("updated_at"),
    })
}

/// Whether `said`, GitHub's refusal of a re-run as the GitHub CLI reports it, is because the
/// run is running already: HTTP 403 with "This workflow is already running". Another 403, or
/// another status, is a refusal of its own.
pub(crate) fn already_running(said: &str) -> bool {
    said.contains("(HTTP 403)") && said.to_ascii_lowercase().contains("already running")
}

/// Whether `said`, why GitHub didn't re-run a run's failed jobs as the GitHub CLI reports it, is
/// a definitive refusal: GitHub answered with an HTTP 4xx status ("... (HTTP 422)") other than a
/// rate limit's or a timeout's, as for a missing permission or a run too old to re-run. A failed
/// connection, a timeout, a server error (5xx) or a rate limit isn't one: the re-run may pass
/// later, and GitHub may even have started it though its answer was lost.
pub(super) fn refused(said: &str) -> bool {
    let status = said
        .rsplit_once("(HTTP ")
        .and_then(|(_, rest)| rest.get(..3)?.parse::<u16>().ok());
    let limited = crate::github::secondary_rate_limit(said)
        || said.to_ascii_lowercase().contains("rate limit");
    !limited && status.is_some_and(|code| (400..500).contains(&code) && !matches!(code, 408 | 429))
}

/// The step that GitHub's `message` says it stopped at the step's own `timeout-minutes`, and those
/// minutes: "The action 'Tests (part 1 of 5)' has timed out after 50 minutes." Nothing may follow,
/// as it does where a failed test prints those words in a quoted string.
pub(crate) fn stopped_step(message: &str) -> Option<(&str, u64)> {
    let (step, limit) = message
        .trim_end()
        .strip_prefix("The action '")?
        .rsplit_once("' has timed out after ")?;
    let (minutes, unit) = limit.split_once(' ')?;
    let minutes = minutes.parse().ok()?;
    matches!(unit, "minutes." | "minutes" | "minute." | "minute").then_some((step, minutes))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #2347: of GitHub's refusals of a re-run, as the GitHub CLI reports them, only a
    /// 403 that says the run is already running means another re-run runs: not another 403,
    /// nor another status that says so.
    #[test]
    fn only_a_403_saying_the_run_is_already_running_means_another_rerun_runs() {
        let refused = |message: &str, status: u16| {
            format!(
                "POST repos/acme/app/actions/runs/100/rerun-failed-jobs: {message} ({message} \
                 (HTTP {status}))"
            )
        };
        assert!(already_running(&refused(
            "This workflow is already running",
            403
        )));
        assert!(!already_running(&refused(
            "Resource not accessible by integration",
            403
        )));
        assert!(!already_running(&refused(
            "This workflow is already running",
            422
        )));
    }
}
