//! How a CI-fix round waits for a failed GitHub Actions job while the job's workflow run goes
//! on (#2968). GitHub gives a job's own log as soon as the job ended, but its run's log, and a
//! re-run of its failed jobs, only once the whole run has completed, which a slow job (such as a
//! Windows half) can keep from happening for most of an hour. So while the run goes on, the
//! round reads the failed job's own log: a failure of the code goes to the model at once, and a
//! failure for GitHub's reasons (#1267) waits for the run to complete, to be re-run then. It
//! waits as long as the run's other jobs are queued or running, up to its workflow's timeout
//! ([`workflow_timeout`]).

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;

use super::{FailedCheck, GithubFailure, check_run_conclusion, github_failure_of};
use crate::github::jobs::job_timeouts;
use crate::github::{Repeat, retry_transient};
use crate::tracker::GhApi;

/// GitHub's limit on a job that sets no `timeout-minutes`: 6 hours.
pub(super) const DEFAULT_JOB_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);

/// How long past its workflow's timeout a round still waits for a run, for GitHub to complete a
/// run whose last job that timeout ended: the 10 minutes it tried for a log before (#1096).
pub(super) const GRACE: Duration = Duration::from_secs(10 * 60);

/// How many workflow files a round reads for a run's timeout: its own and those it calls.
const WORKFLOW_FILES: usize = 8;

/// How deep a workflow's calls of other workflows are followed: GitHub allows 4 levels.
const CALL_DEPTH: usize = 4;

/// The longest the jobs of workflow `path` may run, as `workflows` (YAML by path) set them:
/// the longest of its jobs' `timeout-minutes`, where a job that sets none (or sets it by an
/// expression) has GitHub's 6 hours, and a job that calls another workflow of the repository
/// (`uses: ./<path>`) has that workflow's own timeout. A workflow not in `workflows`, or with
/// no jobs, has 6 hours.
pub(super) fn workflow_timeout(path: &str, workflows: &BTreeMap<String, String>) -> Duration {
    timeout_of(path, workflows, 0)
}

fn timeout_of(path: &str, workflows: &BTreeMap<String, String>, depth: usize) -> Duration {
    let Some(text) = workflows.get(path).filter(|_| depth <= CALL_DEPTH) else {
        return DEFAULT_JOB_TIMEOUT;
    };
    job_timeouts(text)
        .iter()
        .map(
            |(uses, minutes)| match (local_call(uses.as_deref()), minutes) {
                (Some(called), _) => timeout_of(called, workflows, depth + 1),
                (None, Some(minutes)) => minutes_of(minutes).unwrap_or(DEFAULT_JOB_TIMEOUT),
                (None, None) => DEFAULT_JOB_TIMEOUT,
            },
        )
        .max()
        .unwrap_or(DEFAULT_JOB_TIMEOUT)
}

/// The workflow of the repository a job's `uses:` calls: `./.github/workflows/windows.yml`
/// gives `.github/workflows/windows.yml`.
fn local_call(uses: Option<&str>) -> Option<&str> {
    uses?.strip_prefix("./")
}

/// A job's `timeout-minutes:` as a time, if it is a number GitHub takes.
fn minutes_of(value: &str) -> Option<Duration> {
    let minutes: f64 = value.trim().parse().ok()?;
    (minutes.is_finite() && minutes > 0.0 && minutes < 1e6)
        .then(|| Duration::from_secs_f64(minutes * 60.0))
}

/// The timeout of workflow run `run` of repository `slug` ([`workflow_timeout`]), read with
/// `api`: its workflow file and those its jobs call, as its head commit has them. GitHub's 6
/// hours when they can't be read.
pub(super) async fn run_timeout(api: &GhApi, slug: &str, run: &str) -> Duration {
    read_run_timeout(api, slug, run)
        .await
        .unwrap_or(DEFAULT_JOB_TIMEOUT)
}

async fn read_run_timeout(api: &GhApi, slug: &str, run: &str) -> Result<Duration> {
    let endpoint = format!("repos/{slug}/actions/runs/{run}");
    let found = retry_transient(Repeat::Safe, || api.rest("GET", &endpoint, None)).await?;
    let path = found["path"]
        .as_str()
        .context("GitHub didn't name the run's workflow")?;
    // GitHub may give the ref it ran from after the path: `ci.yml@main`.
    let path = path.split_once('@').map_or(path, |(path, _)| path);
    let head = found["head_sha"]
        .as_str()
        .context("GitHub didn't name the run's head")?;
    let mut workflows = BTreeMap::new();
    let mut unread = vec![path.to_owned()];
    while let Some(next) = unread.pop() {
        if workflows.contains_key(&next) || workflows.len() >= WORKFLOW_FILES {
            continue;
        }
        let text = workflow_text(api, slug, &next, head).await?;
        unread.extend(
            job_timeouts(&text)
                .iter()
                .filter_map(|(uses, _)| local_call(uses.as_deref()).map(str::to_owned)),
        );
        workflows.insert(next, text);
    }
    Ok(workflow_timeout(path, &workflows))
}

/// Workflow file `path` of `slug` at commit `head`.
async fn workflow_text(api: &GhApi, slug: &str, path: &str, head: &str) -> Result<String> {
    let endpoint = format!("repos/{slug}/contents/{path}?ref={head}");
    let answer = retry_transient(Repeat::Safe, || api.rest("GET", &endpoint, None))
        .await
        .with_context(|| format!("reading {path}"))?;
    let encoded: String = answer["content"]
        .as_str()
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    let text = data_encoding::BASE64
        .decode(encoded.as_bytes())
        .with_context(|| format!("decoding {path}"))?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// `gh run view` lists the latest jobs of this workflow run. Another job passing,
/// or an earlier green attempt of this job, doesn't settle the failed check.
pub(super) fn passed_since(jobs: &[Value], name_hash: &str, job: u64) -> bool {
    jobs.iter()
        .filter(|other| {
            other["name"]
                .as_str()
                .is_some_and(|name| crate::evidence::sha256_hex(name.as_bytes()) == name_hash)
        })
        .filter_map(|other| Some((other["databaseId"].as_u64()?, other)))
        .max_by_key(|(id, _)| *id)
        .is_some_and(|(id, other)| {
            id > job && check_run_conclusion(other).as_deref() == Some("SUCCESS")
        })
}

/// What a CI-fix round's wait for a failed job's log says, and to whom ([`FailedCheck::log`]).
pub struct LogWait<'a> {
    /// The pull request's head the checks failed on.
    pub(crate) head: &'a str,
    /// The failed checks whose logs the round reads, in turn.
    pub(crate) failed: &'a [FailedCheck],
    pub(crate) report: &'a (dyn for<'n> Fn(&'n str) + Sync),
}

impl LogWait<'_> {
    /// Says that `check`'s log waits for its `run`, which goes on, with the other failed jobs
    /// whose run does too (#4364): not one whose run waits for a person to approve a deployment.
    pub(super) async fn for_log(
        &self,
        api: &GhApi,
        slug: &str,
        check: &FailedCheck,
        run: NonZeroU64,
        timeout: Duration,
    ) -> String {
        let mut runs = BTreeMap::from([(run, true)]);
        let mut going = vec![check];
        for other in self.failed {
            let Some((run, _)) = other.job.filter(|_| !other.same_attempt(check)) else {
                continue;
            };
            let goes_on = match runs.get(&run) {
                Some(goes_on) => *goes_on,
                None => {
                    let status = run_status(api, slug, run).await;
                    let goes_on = status
                        .is_some_and(|status| !matches!(status.as_str(), "completed" | "waiting"));
                    *runs.entry(run).or_insert(goes_on)
                }
            };
            if goes_on {
                going.push(other);
            }
        }
        format!(
            "waiting for {} (up to the workflow's timeout, {})",
            for_log(&going, self.head),
            crate::check_history::span(u64::try_from(timeout.as_millis()).unwrap_or(0))
        )
    }
}

/// What the logs of failed `checks` on `head`, whose runs go on, wait for (#4364).
pub(super) fn for_log(checks: &[&FailedCheck], head: &str) -> String {
    let short: String = head.chars().take(7).collect();
    let names: Vec<String> = checks.iter().map(|check| check.name.clone()).collect();
    let named = crate::worktree::conflicts_named(&names);
    let runs: BTreeSet<_> = checks.iter().map(|c| c.job.map(|(run, _)| run)).collect();
    let run = if runs.len() > 1 { "runs" } else { "run" };
    let (log, job) = if names.len() > 1 {
        ("logs", "jobs")
    } else {
        ("log", "job")
    };
    format!("the {run} to finish to read the {log} of the failed {job} {named} on `{short}`")
}

/// The status of workflow run `run` of `slug`; none when GitHub doesn't say.
pub(super) async fn run_status(api: &GhApi, slug: &str, run: NonZeroU64) -> Option<String> {
    let endpoint = format!("repos/{slug}/actions/runs/{run}");
    let found = retry_transient(Repeat::Safe, || api.rest("GET", &endpoint, None))
        .await
        .ok()?;
    found["status"].as_str().map(str::to_owned)
}

/// What a CI-fix round does about a failed job while the job's run goes on (see
/// [`while_running`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WhileRunning {
    /// Give the model the job's own log now: it failed for its code's reasons.
    ReadNow,
    /// Wait for the run, to re-run the job then, as the step's progress says.
    Wait(String),
    /// Wait for the job's log ([`LogWait::for_log`]).
    WaitForLog,
    /// Stop waiting, saying why. `github`: the job failed for GitHub's reasons, so no evidence
    /// report stands in for its log.
    GiveUp { why: String, github: bool },
}

/// What a CI-fix round does about failed check `check`, a GitHub Actions job, while its run
/// goes on with status `status` (any but `completed`), with the job's own log when GitHub gave
/// it (`own`), the GitHub failure that its annotation, without a log, or its failed setup step
/// shows (`named`), whether the job is a re-run (`rerun`), and whether it waited past the run's
/// workflow's `timeout` (`past`):
/// - a log whose failure isn't GitHub's goes to the model at once, as does that of a re-run
///   that ran past its time limit;
/// - else, while the run's other jobs are queued or running and within the timeout, it waits:
///   for the run to complete, to re-run a job that failed for GitHub's reasons, or for the
///   job's log;
/// - else it stops waiting: a run that waits for a person to approve a deployment runs no
///   other job until someone does.
pub(super) fn while_running(
    check: &str,
    status: &str,
    own: Option<&str>,
    named: Option<&str>,
    rerun: bool,
    past: bool,
    timeout: Duration,
) -> WhileRunning {
    let github = own
        .and_then(|log| github_failure_of(log, rerun))
        .or_else(|| named.map(|why| GithubFailure::Said(why.to_owned())));
    if own.is_some() && github.is_none() {
        return WhileRunning::ReadNow;
    }
    let timeout = crate::check_history::span(u64::try_from(timeout.as_millis()).unwrap_or(0));
    let stopped = if status == "waiting" {
        Some("waits for a person to approve a deployment".to_owned())
    } else if past {
        Some(format!(
            "didn't complete within its workflow's timeout ({timeout})"
        ))
    } else {
        None
    };
    match (github, stopped) {
        (Some(failure), Some(stopped)) => {
            let failed = match failure {
                GithubFailure::Said(why) => format!(" failed for GitHub's reasons ({why})"),
                GithubFailure::StepTimeout(why) => format!(": {why}"),
            };
            WhileRunning::GiveUp {
                why: format!("`{check}`{failed}, but its run {stopped}, so it couldn't be re-run"),
                github: true,
            }
        }
        (None, Some(stopped)) => WhileRunning::GiveUp {
            why: format!("the failed job's run {stopped}, and GitHub didn't provide the job's log"),
            github: false,
        },
        (Some(GithubFailure::StepTimeout(why)), None) => WhileRunning::Wait(format!(
            "`{check}`: {why}, so it runs once more, once its run's other jobs finish (up to the \
             workflow's timeout, {timeout})"
        )),
        (Some(GithubFailure::Said(why)), None) => WhileRunning::Wait(format!(
            "`{check}` failed for GitHub's reasons ({why}): waiting for its run's other jobs to \
             finish before re-running it (up to the workflow's timeout, {timeout})"
        )),
        (None, None) => WhileRunning::WaitForLog,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HOUR: Duration = Duration::from_secs(60 * 60);

    #[test]
    fn only_a_newer_success_of_the_same_job_ends_the_log_wait() {
        let jobs = [
            json!({"databaseId": 716, "name": "lint", "status": "completed", "conclusion": "success"}),
            json!({"databaseId": 714, "name": "test", "status": "completed", "conclusion": "success"}),
            json!({"databaseId": 715, "name": "test", "status": "in_progress"}),
        ];
        let name = crate::evidence::sha256_hex(b"test");
        assert!(!passed_since(&jobs, &name, 713));
        assert!(!passed_since(&jobs[..2], &name, 714));
        assert!(!passed_since(&jobs[..2], &name, 715));
        assert!(passed_since(&jobs[..2], &name, 713));
    }

    fn workflows(files: &[(&str, &str)]) -> BTreeMap<String, String> {
        files
            .iter()
            .map(|(path, text)| (format!(".github/workflows/{path}"), (*text).to_owned()))
            .collect()
    }

    /// Issue #2968: a round waits for a run up to its workflow's timeout, the longest of its
    /// jobs' `timeout-minutes`, through the workflows its jobs call, where a job that sets none,
    /// or sets it by an expression, has GitHub's 6 hours, as does a workflow it can't read.
    #[test]
    fn a_runs_timeout_is_its_longest_jobs_through_the_workflows_it_calls_else_six_hours() {
        let ci = "name: ci\non: pull_request\njobs:\n  test:\n    runs-on: ubuntu-latest\n    \
            timeout-minutes: 30\n  windows:\n    uses: ./.github/workflows/windows.yml\n";
        let windows = "on: workflow_call\njobs:\n  test-windows:\n    runs-on: windows-latest\n    \
            timeout-minutes: 75 # the slow half\n  lint:\n    timeout-minutes: '10'\n";
        let ci_yml = ".github/workflows/ci.yml";
        let both = workflows(&[("ci.yml", ci), ("windows.yml", windows)]);
        assert_eq!(
            workflow_timeout(ci_yml, &both),
            75 * Duration::from_secs(60)
        );
        // The called workflow unread, or a job without a number, has 6 hours.
        let alone = workflows(&[("ci.yml", ci)]);
        assert_eq!(workflow_timeout(ci_yml, &alone), 6 * HOUR);
        for job in [
            "    runs-on: ubuntu-latest\n",
            "    timeout-minutes: ${{ inputs.minutes }}\n",
            "    uses: acme/shared/.github/workflows/ci.yml@v1\n",
        ] {
            let text = format!("jobs:\n  quick:\n    timeout-minutes: 5\n  other:\n{job}");
            let read = workflows(&[("ci.yml", &text)]);
            assert_eq!(workflow_timeout(ci_yml, &read), 6 * HOUR, "{job}");
        }
        let quick = workflows(&[("ci.yml", "jobs:\n  quick:\n    timeout-minutes: 5\n")]);
        assert_eq!(
            workflow_timeout(ci_yml, &quick),
            5 * Duration::from_secs(60)
        );
        assert_eq!(workflow_timeout(ci_yml, &workflows(&[])), 6 * HOUR);
        // A workflow that calls itself ends.
        let looped = "jobs:\n  again:\n    uses: ./.github/workflows/ci.yml\n";
        let looped = workflows(&[("ci.yml", looped)]);
        assert_eq!(workflow_timeout(ci_yml, &looped), 6 * HOUR);
    }

    /// Issue #2968: the reason a round's progress gives for a failure of GitHub's, read from the
    /// job's own log while its run goes on, is read from the log redacted, so a secret in the
    /// marked error, such as a URL's password, never reaches the step's progress.
    #[test]
    fn the_reason_for_a_failure_of_githubs_is_read_from_the_redacted_own_log() {
        let raw = "2026-12-17T10:02:00.1Z ##[error]Failed to download \
            https://bob:hunter2secret@example.com/tool.tar.gz\n";
        let own = super::super::own_log_text(raw.as_bytes()).unwrap();
        let WhileRunning::Wait(note) =
            while_running("test", "in_progress", Some(&own), None, false, false, HOUR)
        else {
            panic!("a failed download waits for the run");
        };
        assert!(!note.contains("hunter2secret"), "{note}");
        assert!(
            note.contains("https://bob:[REDACTED:url-password]@example.com"),
            "{note}"
        );
        assert_eq!(super::super::own_log_text(b" \n"), None);
    }

    /// Issue #2968: while a failed job's run goes on, a job whose own log shows a failure of
    /// its code goes to the model at once. One that failed for GitHub's reasons, such as a
    /// runner that shut down, waits for the run to complete to be re-run, as one without a
    /// log yet waits for it, and the step's progress says so. Past the workflow's timeout, or
    /// once the run waits for a person to approve a deployment, the round stops waiting.
    #[test]
    fn while_a_failed_jobs_run_goes_on_only_a_failure_of_its_code_goes_to_the_model_at_once() {
        let shutdown = "2026-12-17T10:02:00.1Z ##[error]The runner has received a shutdown \
            signal. This can happen when the runner service is stopped.\n\
            2026-12-17T10:02:00.2Z ##[error]Process completed with exit code 143.\n";
        let failed_test = "2026-12-17T10:02:00.1Z test serves_pages ... FAILED\n\
            2026-12-17T10:02:00.2Z ##[error]Process completed with exit code 101.\n";
        let why = "The runner has received a shutdown signal. This can happen when the runner \
            service is stopped.";
        for status in ["in_progress", "queued", "waiting"] {
            for past in [false, true] {
                assert_eq!(
                    while_running("test", status, Some(failed_test), None, false, past, HOUR),
                    WhileRunning::ReadNow,
                    "{status} {past}"
                );
            }
        }
        for status in ["in_progress", "queued", "pending", "requested"] {
            assert_eq!(
                while_running("test", status, Some(shutdown), None, false, false, 6 * HOUR),
                WhileRunning::Wait(format!(
                    "`test` failed for GitHub's reasons ({why}): waiting for its run's other \
                     jobs to finish before re-running it (up to the workflow's timeout, 6 h)"
                )),
                "{status}"
            );
            assert_eq!(
                while_running(
                    "test",
                    status,
                    None,
                    None,
                    false,
                    false,
                    75 * Duration::from_secs(60)
                ),
                WhileRunning::WaitForLog,
                "{status}"
            );
        }
        assert_eq!(
            while_running(
                "test",
                "in_progress",
                Some(shutdown),
                None,
                false,
                true,
                6 * HOUR
            ),
            WhileRunning::GiveUp {
                why: format!(
                    "`test` failed for GitHub's reasons ({why}), but its run didn't complete \
                     within its workflow's timeout (6 h), so it couldn't be re-run"
                ),
                github: true,
            }
        );
        assert_eq!(
            while_running("test", "in_progress", None, None, false, true, 6 * HOUR),
            WhileRunning::GiveUp {
                why: "the failed job's run didn't complete within its workflow's timeout (6 h), \
                      and GitHub didn't provide the job's log"
                    .to_owned(),
                github: false,
            }
        );
        assert_eq!(
            while_running("test", "waiting", None, None, false, false, 6 * HOUR),
            WhileRunning::GiveUp {
                why: "the failed job's run waits for a person to approve a deployment, and \
                      GitHub didn't provide the job's log"
                    .to_owned(),
                github: false,
            }
        );
        assert!(matches!(
            while_running(
                "test",
                "waiting",
                Some(shutdown),
                None,
                false,
                false,
                6 * HOUR
            ),
            WhileRunning::GiveUp { github: true, .. }
        ));
    }

    #[test]
    fn a_wait_for_logs_names_the_failed_jobs_and_the_short_head() {
        let failed = |name: &str, run: u64, job: u64| {
            let mut check = FailedCheck::named(name);
            check.job = Some((run.try_into().unwrap(), job.try_into().unwrap()));
            check
        };
        let (one, two, other) = (failed("a", 1, 1), failed("b", 1, 2), failed("c", 2, 3));
        let head = "d38eed2f0c1b2a3948576a6b5c4d3e2f1a0b9c8d";
        assert_eq!(
            for_log(&[&one], head),
            "the run to finish to read the log of the failed job `a` on `d38eed2`"
        );
        assert_eq!(
            for_log(&[&one, &two], head),
            "the run to finish to read the logs of the failed jobs `a`, `b` on `d38eed2`"
        );
        assert_eq!(
            for_log(&[&one, &other], head),
            "the runs to finish to read the logs of the failed jobs `a`, `c` on `d38eed2`"
        );
    }

    /// A job's first timeout waits for its free re-run; the re-run's goes to the model at once,
    /// even when a long runner name cuts the limit from the reason. A lost runner still waits.
    #[test]
    fn only_a_reruns_timeout_goes_to_the_model_while_its_run_goes_on() {
        let timeout = format!(
            "##[error]The job running on runner {} has exceeded the maximum execution time of \
             30 minutes.",
            "build-".repeat(9)
        );
        let lost = "##[error]The hosted runner lost communication with the server.";
        let looks =
            |log, rerun| while_running("test", "in_progress", Some(log), None, rerun, false, HOUR);
        assert!(matches!(looks(&timeout, false), WhileRunning::Wait(_)));
        assert_eq!(looks(&timeout, true), WhileRunning::ReadNow);
        assert!(matches!(looks(lost, true), WhileRunning::Wait(_)));
    }
}
