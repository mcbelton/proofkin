//! The jobs of the check runs on a pull request's head (#1717). A GitHub Actions check run runs
//! one job of one workflow file: a job of its own workflow run's file, or, through a job of that
//! workflow that calls another (`uses: ./.github/workflows/windows.yml`), a job of the called
//! one, which GitHub names `<calling job> / <its job>`. So ci.yml's `windows / test-windows`
//! and windows.yml's own `test-windows` run one job, while a `test-windows` job of another
//! workflow is another job.
//!
//! A head can have more than one run of a job: a person cancels runs and starts others, and a
//! concurrency group cancels a run another one supersedes. A cancelled check run that another
//! run of its job on the head replaced (one that passed, failed or hasn't finished) doesn't
//! count: that run counts for the job instead (see [`replaced`]). One that none replaced, its
//! pull request step re-runs through GitHub Actions' "re-run a job" API (see
//! [`GithubCredentials::rerun_job`] and [`crate::pulls::reruns`]).

use std::collections::HashMap;
use std::num::NonZeroU64;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::batches::{yaml_children, yaml_key, yaml_lines, yaml_unquote};
use super::{GithubCredentials, Repeat, Transient, retry_transient};
use crate::pulls::ci::{actions_job, check_run_conclusion};
use crate::tracker::GhApi;

/// A job of a workflow file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Job {
    /// The workflow's file, as `.github/workflows/windows.yml`.
    pub(crate) workflow: String,
    /// The name of its check runs when the workflow runs on its own, as `test-windows`.
    pub(crate) name: String,
}

/// A job of a workflow that calls another workflow of the repository (`uses: ./<path>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Call {
    /// The calling workflow's file.
    caller: String,
    /// The calling job, by the name its check runs' names start with, before ` / `.
    job: String,
    /// The called workflow's file.
    called: String,
}

/// The jobs of workflow `text` that call another workflow of the repository
/// (`uses: ./<path>`): each one by the name GitHub gives their check runs before ` / ` (the
/// job's `name:`, else its ID), with the path of the workflow it calls.
pub(super) fn calls_in(text: &str) -> Vec<(String, String)> {
    workflow_jobs(text)
        .into_iter()
        .filter_map(|(job, uses)| Some((job, uses?.strip_prefix("./")?.to_owned())))
        .collect()
}

/// The jobs of workflow `text`, each by the name GitHub gives its check runs (the job's
/// `name:`, else its ID), with what it `uses:`, if anything.
pub(super) fn workflow_jobs(text: &str) -> Vec<(String, Option<String>)> {
    jobs_with(text, &["name", "uses"])
        .into_iter()
        .map(|(id, fields)| {
            let name = fields[0].filter(|name| !name.is_empty());
            (name.unwrap_or(id).to_owned(), fields[1].map(str::to_owned))
        })
        .collect()
}

/// The jobs of workflow `text`, each with what it `uses:` and its `timeout-minutes:`, if
/// anything (#2968).
pub(crate) fn job_timeouts(text: &str) -> Vec<(Option<String>, Option<String>)> {
    jobs_with(text, &["uses", "timeout-minutes"])
        .into_iter()
        .map(|(_, fields)| (fields[0].map(str::to_owned), fields[1].map(str::to_owned)))
        .collect()
}

/// The jobs of workflow `text`, each by its ID, with the value of each of `fields` it sets.
fn jobs_with<'a>(text: &'a str, fields: &[&str]) -> Vec<(&'a str, Vec<Option<&'a str>>)> {
    let lines = yaml_lines(text);
    let Some(start) = lines.iter().position(|(indent, line)| {
        *indent == 0 && yaml_key(line).is_some_and(|(key, _)| key == "jobs")
    }) else {
        return Vec::new();
    };
    let jobs = yaml_children(&lines, start);
    let Some(level) = jobs.first().map(|(indent, _)| *indent) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for (at, &(indent, line)) in jobs.iter().enumerate() {
        let Some((id, _)) = yaml_key(line).filter(|_| indent == level) else {
            continue;
        };
        let body = yaml_children(jobs, at);
        let field = |name: &str| {
            let level = body.first()?.0;
            body.iter()
                .filter(|(indent, _)| *indent == level)
                .find_map(|&(_, line)| yaml_key(line).filter(|(key, _)| *key == name))
                .map(|(_, value)| yaml_unquote(value))
        };
        found.push((id, fields.iter().map(|name| field(name)).collect()));
    }
    found
}

/// Every job of `workflows` (paths and YAML) that calls another workflow (see [`calls_in`]).
pub(crate) fn workflow_calls(workflows: &[(String, String)]) -> Vec<Call> {
    workflows
        .iter()
        .flat_map(|(path, text)| {
            calls_in(text).into_iter().map(|(job, called)| Call {
                caller: path.clone(),
                job,
                called,
            })
        })
        .collect()
}

/// The workflow file of each workflow run GitHub Actions lists in `runs` (its REST API's
/// answer), by the run's ID.
pub(super) fn run_files(runs: &Value) -> HashMap<u64, String> {
    runs["workflow_runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|run| {
            let path = run["path"].as_str()?;
            // GitHub may give the ref it ran from after the path: `ci.yml@main`.
            let path = path.split_once('@').map_or(path, |(path, _)| path);
            Some((run["id"].as_u64()?, path.to_owned()))
        })
        .collect()
}

/// Whether `check`, a node of a head's rollup, is a GitHub Actions check run that was
/// cancelled: another run of its job may have replaced it.
pub(crate) fn cancelled_run(check: &Value) -> bool {
    check["checkSuite"]["app"]["slug"] == "github-actions"
        && check_run_conclusion(check).as_deref() == Some("CANCELLED")
}

/// Which of `checks`, the nodes of a head's rollup, are cancelled check runs that another run
/// of their job on the head replaced: one that passed, failed or hasn't finished, which counts
/// for the job instead. A skipped run, or another cancelled one, replaces none. `job` gives the
/// job a check run runs, when it can tell: a check run whose job it can't tell neither replaces
/// another nor is replaced.
pub(crate) fn replaced(checks: &[Value], job: impl Fn(&Value) -> Option<Job>) -> Vec<bool> {
    let read: Vec<(Option<Job>, Option<String>)> = checks
        .iter()
        .map(|check| (job(check), check_run_conclusion(check)))
        .collect();
    let counts = |conclusion: &Option<String>| {
        !matches!(conclusion.as_deref(), Some("CANCELLED" | "SKIPPED"))
    };
    read.iter()
        .enumerate()
        .map(|(at, (its, conclusion))| {
            its.is_some()
                && conclusion.as_deref() == Some("CANCELLED")
                && read.iter().enumerate().any(|(other, (job, conclusion))| {
                    other != at && job == its && counts(conclusion)
                })
        })
        .collect()
}

/// The jobs of the GitHub Actions check runs on a head.
pub(crate) struct HeadJobs {
    /// The workflow file of each workflow run on the head, by the run's ID.
    runs: HashMap<u64, String>,
    /// The jobs of the repository's workflows that call another.
    calls: Vec<Call>,
    host: String,
    slug: String,
}

impl HeadJobs {
    /// The jobs of the check runs on a head of `slug` on `host`, whose workflow runs GitHub
    /// Actions lists as `runs` (its REST API's answer), where `calls` are the jobs of the
    /// repository's workflows that call another.
    pub(crate) fn new(runs: &Value, calls: Vec<Call>, host: &str, slug: &str) -> Self {
        Self {
            runs: run_files(runs),
            calls,
            host: host.to_owned(),
            slug: slug.to_owned(),
        }
    }

    /// The workflow run and job IDs of check run `check` (a node of the head's rollup), if it
    /// is a GitHub Actions job of the repository: for GitHub Actions, a check run's ID is its
    /// job's.
    pub(crate) fn job_ids(&self, check: &Value) -> Option<(NonZeroU64, NonZeroU64)> {
        if check["checkSuite"]["app"]["slug"] != "github-actions" {
            return None;
        }
        actions_job(&self.host, &self.slug, check["detailsUrl"].as_str()?)
    }

    /// The job check run `check` (a node of the head's rollup) runs, if it is a GitHub Actions
    /// job of a workflow run on the head: through each calling job its name starts with, the
    /// job of the workflow that job calls.
    pub(crate) fn job_of(&self, check: &Value) -> Option<Job> {
        let (run, _) = self.job_ids(check)?;
        Some(Job::resolve(
            self.runs.get(&run.get())?,
            check["name"].as_str()?,
            &self.calls,
        ))
    }
}

impl Job {
    /// Resolve the job as named by either the check rollup or the run's jobs endpoint.
    pub(crate) fn resolve<'a>(mut workflow: &'a str, mut name: &str, calls: &'a [Call]) -> Self {
        while let Some((called, rest)) = calls.iter().find_map(|call| {
            let rest = name.strip_prefix(call.job.as_str())?.strip_prefix(" / ")?;
            (call.caller == workflow).then_some((call.called.as_str(), rest))
        }) {
            workflow = called;
            name = rest;
        }
        Job {
            workflow: workflow.to_owned(),
            name: name.to_owned(),
        }
    }
}

impl GithubCredentials {
    pub(crate) async fn workflow_calls(&self, slug: &str) -> Result<Vec<Call>> {
        let workflows = self
            .workflow_texts(slug)
            .await
            .context("reading the repository's workflows")?;
        Ok(workflow_calls(&workflows.unwrap_or_default()))
    }

    /// The jobs of check runs `checks` on `head` of `slug` on `host` (see [`HeadJobs`]), by the
    /// workflow runs GitHub Actions lists on the head. The jobs that call other workflows, as
    /// the repository's default branch has them, are read only once a check run's name says it
    /// ran through one (` / `), and only once: `calls` keeps them.
    pub(crate) async fn head_jobs(
        &self,
        host: &str,
        slug: &str,
        head: &str,
        checks: &[Value],
        calls: &mut Option<Vec<Call>>,
    ) -> Result<HeadJobs> {
        let endpoint = format!("repos/{slug}/actions/runs?head_sha={head}&per_page=100");
        let runs = GhApi::new(self.clone())
            .rest("GET", &endpoint, None)
            .await
            .context("listing the workflow runs on the pull request's head")?;
        let through = checks.iter().any(|check| {
            check["name"]
                .as_str()
                .is_some_and(|name| name.contains(" / "))
        });
        if through && calls.is_none() {
            *calls = Some(self.workflow_calls(slug).await?);
        }
        let calls = calls.as_ref().filter(|_| through).cloned();
        Ok(HeadJobs::new(&runs, calls.unwrap_or_default(), host, slug))
    }

    /// Re-runs job `job` of workflow run `run` of `slug`, with the jobs that need it, through
    /// GitHub Actions' "re-run a job" API (`POST /repos/{owner}/{repo}/actions/jobs/{job}/rerun`),
    /// as `gh run rerun RUN --job JOB` does: for GitHub Actions, a check run's ID is its job's
    /// (#1717). GitHub re-runs no job of a run that hasn't finished: a refusal while the run,
    /// read then, hasn't is [`JobRerun::RunUnfinished`]; any other is [`JobRerun::Refused`]. A
    /// failure that passes ([`Transient`]) fails: GitHub may have taken the re-run, as a later
    /// look at the head's checks tells.
    pub(crate) async fn rerun_job(
        &self,
        slug: &str,
        run: NonZeroU64,
        job: NonZeroU64,
    ) -> Result<JobRerun> {
        let api = GhApi::new(self.clone());
        let endpoint = format!("repos/{slug}/actions/jobs/{job}/rerun");
        let rerun = retry_transient(Repeat::IfUnsent, || api.rest("POST", &endpoint, None)).await;
        let error = match rerun {
            Ok(_) => return Ok(JobRerun::Started),
            Err(error) => error,
        };
        let said = format!("{error:#}");
        if Transient::of(&said).is_some() {
            return Err(error.context("re-running the cancelled job"));
        }
        if !self.workflow_run_finished(slug, run).await? {
            return Ok(JobRerun::RunUnfinished);
        }
        let said = said
            .strip_prefix(&format!("POST {endpoint}: "))
            .unwrap_or(&said);
        Ok(JobRerun::Refused(refusal_words(said)))
    }

    /// Whether workflow run `run` of `slug` has finished, as GitHub Actions says.
    pub(crate) async fn workflow_run_finished(&self, slug: &str, run: NonZeroU64) -> Result<bool> {
        let api = GhApi::new(self.clone());
        let endpoint = format!("repos/{slug}/actions/runs/{run}");
        let found = retry_transient(Repeat::Safe, || api.rest("GET", &endpoint, None))
            .await
            .context("reading the cancelled job's workflow run")?;
        Ok(found["status"].as_str() == Some("completed"))
    }
}

/// What GitHub Actions did when asked to re-run a job (see [`GithubCredentials::rerun_job`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobRerun {
    /// It re-runs the job.
    Started,
    /// It refused because the job's workflow run hasn't finished: it re-runs a job of a run
    /// only once the run has finished.
    RunUnfinished,
    /// It refused, saying why, in a line of plain text.
    Refused(String),
}

/// GitHub's refusal `said`, as the GitHub CLI reports it, in a line of plain text of at most
/// 200 characters. The CLI's line repeats GitHub's message with the HTTP status after it ("Not
/// allowed (Not allowed (HTTP 403))"): the line alone says it.
fn refusal_words(said: &str) -> String {
    let said = said
        .match_indices(" (")
        .find_map(|(at, _)| {
            let line = said[at + 2..].strip_suffix(')')?;
            line.starts_with(&said[..at]).then_some(line)
        })
        .unwrap_or(said);
    let said = said.replace(char::is_control, " ").replace('`', "'");
    let said = said.trim();
    let mut words: String = said.chars().take(200).collect();
    if said.chars().nth(200).is_some() {
        words.push('…');
    }
    words
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// As this repository's ci.yml runs: its `windows` job calls windows.yml for a pull
    /// request labeled `windows`.
    const CI_YML: &str = "name: ci\non:\n  pull_request:\njobs:\n  test:\n    \
        runs-on: ubuntu-latest\n  windows:\n    \
        if: contains(github.event.pull_request.labels.*.name, 'windows')\n    \
        uses: ./.github/workflows/windows.yml\n";

    /// The workflows of acme/app: ci.yml, windows.yml (which ci.yml calls) and docs.yml, which
    /// has a `test-windows` job of its own.
    pub(crate) fn workflows() -> Vec<(String, String)> {
        let windows = "name: windows\non:\n  pull_request:\n    types: [labeled]\n  \
            workflow_call:\njobs:\n  test-windows:\n    runs-on: windows-latest\n";
        let docs = "name: docs\non:\n  pull_request:\njobs:\n  test-windows:\n    \
            runs-on: windows-latest\n";
        vec![
            (".github/workflows/ci.yml".to_owned(), CI_YML.to_owned()),
            (
                ".github/workflows/windows.yml".to_owned(),
                windows.to_owned(),
            ),
            (".github/workflows/docs.yml".to_owned(), docs.to_owned()),
        ]
    }

    /// The workflow runs on a head of acme/app: 1 of ci.yml, 2 and 3 of windows.yml (one from
    /// `main`, as GitHub may name it), 4 of docs.yml.
    pub(crate) fn runs() -> Value {
        json!({ "workflow_runs": [
            { "id": 1, "path": ".github/workflows/ci.yml" },
            { "id": 2, "path": ".github/workflows/windows.yml@main" },
            { "id": 3, "path": ".github/workflows/windows.yml" },
            { "id": 4, "path": ".github/workflows/docs.yml" },
        ] })
    }

    /// A GitHub Actions check run of `name`, of job 9 of workflow run `run` of acme/app:
    /// completed with `conclusion`, else in progress.
    pub(crate) fn check(name: &str, run: u64, conclusion: Option<&str>) -> Value {
        json!({
            "name": name,
            "status": if conclusion.is_some() { "COMPLETED" } else { "IN_PROGRESS" },
            "conclusion": conclusion,
            "startedAt": "2026-12-09T17:48:20Z",
            "checkSuite": { "app": { "slug": "github-actions" } },
            "detailsUrl": format!("https://github.com/acme/app/actions/runs/{run}/job/9"),
        })
    }

    /// Issue #1717: a check run runs a job of its workflow run's file or, through a job of that
    /// workflow that calls another, the called workflow's job its name gives after that job's
    /// (` / `). So ci.yml's `windows / test-windows` and windows.yml's `test-windows` are one
    /// job, and docs.yml's `test-windows` another; a check run of another app or of a run
    /// GitHub doesn't list on the head is none it can tell.
    #[test]
    fn a_check_run_runs_its_workflows_job_or_through_a_calling_job_the_called_workflows() {
        let jobs = HeadJobs::new(
            &runs(),
            workflow_calls(&workflows()),
            "github.com",
            "acme/app",
        );
        let job = |workflow: &str, name: &str| {
            Some(Job {
                workflow: format!(".github/workflows/{workflow}"),
                name: name.to_owned(),
            })
        };
        let windows = job("windows.yml", "test-windows");
        assert_eq!(jobs.job_of(&check("test-windows", 3, None)), windows);
        assert_eq!(jobs.job_of(&check("test-windows", 2, None)), windows);
        assert_eq!(
            jobs.job_of(&check("windows / test-windows", 1, None)),
            windows
        );
        assert_eq!(jobs.job_of(&check("test", 1, None)), job("ci.yml", "test"));
        assert_eq!(
            jobs.job_of(&check("test-windows", 4, None)),
            job("docs.yml", "test-windows")
        );
        // A name that only starts like a calling job's isn't run through it.
        assert_eq!(
            jobs.job_of(&check("windows-lint", 1, None)),
            job("ci.yml", "windows-lint")
        );
        let mut other_app = check("test-windows", 3, None);
        other_app["checkSuite"]["app"]["slug"] = json!("circleci");
        assert_eq!(jobs.job_of(&other_app), None);
        assert_eq!(jobs.job_of(&check("test-windows", 5, None)), None);
        // Only a cancelled run that another run of its job replaced is replaced.
        let checks = [
            check("windows / test-windows", 1, Some("CANCELLED")),
            check("test-windows", 3, Some("SKIPPED")),
            check("test-windows", 4, Some("SUCCESS")),
            check("test", 1, Some("CANCELLED")),
            check("test", 1, Some("FAILURE")),
        ];
        let read = replaced(&checks, |check| jobs.job_of(check));
        assert_eq!(read, [false, false, false, true, false]);
    }

    /// Issue #1717: what GitHub said when it refused to re-run a job reads as one plain line:
    /// GitHub's message once, with its HTTP status, though the GitHub CLI's line repeats it.
    #[test]
    fn a_refused_reruns_words_say_githubs_message_once_on_one_line() {
        assert_eq!(
            refusal_words(
                "Resource not accessible by integration (Resource not accessible by \
                 integration (HTTP 403))"
            ),
            "Resource not accessible by integration (HTTP 403)"
        );
        assert_eq!(
            refusal_words("Not allowed (yet) (Not allowed (yet) (HTTP 403))"),
            "Not allowed (yet) (HTTP 403)"
        );
        assert_eq!(
            refusal_words("the GitHub CLI failed: gh: Not Found (HTTP 404)"),
            "the GitHub CLI failed: gh: Not Found (HTTP 404)"
        );
        assert_eq!(refusal_words(" `job`\nrefused "), "'job' refused");
        let long = refusal_words(&"x".repeat(300));
        assert_eq!(long.chars().count(), 201);
        assert!(long.ends_with('…'));
    }
}
