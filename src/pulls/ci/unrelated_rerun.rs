//! The one re-run of a head's failed jobs that uses no CI fix because their failures look
//! unrelated to the pull request's change (#4664). [`UnrelatedLook::judge`] reads what
//! [`super::unrelated::decide`] asks for, [`UnrelatedLook::start`] saves the re-run on the pull
//! request ([`UnrelatedRerun`]) before it asks GitHub for it, and [`UnrelatedLook::look`] says
//! what came of it. Whatever can't be read goes to the CI fix.

use std::cell::RefCell;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::num::NonZeroU64;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::flakes::Pending;
use super::unrelated::{Decision, FailedJob, Tree, UnrelatedTest, Why, decide};
use super::{
    CiLog, CiRerun, FailedCheck, FlakeRerun, evidence, excerpt, failed_test, job_log_now,
    named_failures, only_blames, plain_words, same_attempts, same_test, shown_name, waiting,
    with_evidence_reports,
};
use crate::evidence::sha256_hex;
use crate::github::jobs::Job;
use crate::github::{GithubCredentials, Repeat, Repo, retry_transient};
use crate::profile::INHERITED_CREDENTIAL_VARS;
use crate::pulls::claims::CiTests;
use crate::pulls::maintenance::Stop;
use crate::pulls::reruns::{Outcome, UnrelatedFailure, UnrelatedJob, UnrelatedRerun};
use crate::tracker::GhApi;

/// The most failed tests of a re-run: more at once hardly are flakes.
const MAX_TESTS: usize = 50;

/// The longest name of a job the re-run's comment gives.
const MAX_NAME: usize = 200;

/// What a pull request step knows of a head's unrelated failures.
#[derive(Default)]
pub(crate) struct UnrelatedLook {
    /// The attempts already left to a CI fix.
    judged: Vec<FailedCheck>,
    held: Option<Held>,
    saved: Option<Kept>,
    /// The logs of the first run, by the hash of their check's name.
    first: Vec<(String, CiLog)>,
}

/// A re-run to ask GitHub for once its runs completed.
struct Held {
    pending: Pending,
    record: UnrelatedRerun,
    logs: Vec<(FailedCheck, CiLog)>,
}

/// A re-run saved on the pull request, in comment `comment`.
struct Kept {
    record: UnrelatedRerun,
    comment: u64,
    /// This process asked GitHub for it, and GitHub took it.
    asked: bool,
    /// The step's card has what came of it.
    told: bool,
}

/// What [`UnrelatedLook::look`] found of a re-run.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Looked {
    /// Nothing new.
    Nothing,
    /// Its jobs passed: what the card says of each, and the feed too when it is `new`, not
    /// read back after a restart.
    Passed { notes: Vec<String>, new: bool },
    /// A job failed again: a CI fix gets the logs of both runs.
    Failed,
    /// GitHub never started it: a CI fix looks at these checks.
    NotStarted(Vec<String>),
}

/// Whether `log` may name a failure to judge, so that others cost no request: a job's own whole
/// log, in which a step failed by its exit code, and which names a failed test or the jobs it
/// failed for.
pub(crate) fn worth_judging(log: &CiLog) -> bool {
    let Some(whole) = log.whole.as_deref() else {
        return false;
    };
    let (mut exits, mut test) = (false, false);
    for line in whole.lines() {
        let text = excerpt::own_text(line);
        exits |= text.starts_with("##[error]Process completed with exit code");
        test |= failed_test(&text).is_some();
    }
    log.kept.is_none()
        && log.github_failure.is_none()
        && exits
        && (test || only_blames(whole).is_some())
}

impl UnrelatedLook {
    /// Whether the step may still re-run failed `checks`: it re-runs a head once.
    pub(crate) fn may_judge(&self, checks: &[FailedCheck]) -> bool {
        self.saved.is_none() && !same_attempts(&self.judged, checks)
    }

    pub(crate) fn waits_for(&self, checks: &[FailedCheck]) -> bool {
        self.held
            .as_ref()
            .is_some_and(|held| same_attempts(&held.pending.checks, checks))
    }

    /// A person's Retry asks for a CI fix now, not for the re-run that waits.
    pub(super) fn asked(&mut self) {
        if let Some(held) = self.held.take() {
            self.judged = held.pending.checks;
        }
    }

    /// Takes in the re-run comment `comment` saves, unless the step knows of one.
    pub(crate) fn restore(&mut self, record: &UnrelatedRerun, comment: u64) {
        self.saved.get_or_insert_with(|| Kept {
            record: record.clone(),
            comment,
            asked: false,
            told: false,
        });
    }

    /// Whether [`Self::look`] has something to look for.
    pub(crate) fn unsettled(&self) -> bool {
        self.saved
            .as_ref()
            .is_some_and(|kept| match kept.record.outcome {
                None => true,
                Some(outcome) => outcome == Outcome::Passed && !kept.told,
            })
    }

    /// Judges failed checks `queued` on `head` of `branch`, with their `logs`: they wait for
    /// [`Self::start`] when every failed job of their runs looks unrelated to the change, else
    /// it says why a CI fix looks at them.
    pub(crate) async fn judge(
        &mut self,
        repo: &Repo,
        creds: &GithubCredentials,
        (branch, head): (&str, &str),
        queued: &[FailedCheck],
        logs: Vec<(FailedCheck, CiLog)>,
    ) -> Option<String> {
        match gather(repo, creds, branch, head, logs).await {
            Ok((record, logs)) => {
                self.held = Some(Held {
                    pending: Pending {
                        checks: queued.to_vec(),
                        jobs: Vec::new(),
                        until: None,
                    },
                    record,
                    logs,
                });
                None
            }
            Err(why) => {
                self.judged = queued.to_vec();
                let why = crate::redact::redact(&format!("{why:#}")).0;
                Some(crate::runs::one_line(&why).chars().take(300).collect())
            }
        }
    }

    /// Re-runs the failed jobs that wait, once their runs completed: saves the re-run in a
    /// comment on pull request `number` first, so a restarted step knows of it.
    pub(crate) async fn start(
        &mut self,
        repo: &Repo,
        creds: &GithubCredentials,
        number: u64,
    ) -> Result<FlakeRerun> {
        let Some(held) = &mut self.held else {
            return Ok(FlakeRerun::No);
        };
        let api = GhApi::new(creds.clone());
        let slug = &repo.slug;
        let mut changed = false;
        let runs = runs_of(&held.record);
        for (&run, &attempt) in &runs {
            let now = RunNow::read(&api, slug, run).await?;
            if now.attempt != attempt {
                changed = true;
                break;
            }
            if !now.completed() {
                let (until, timeout) = match held.pending.until {
                    Some(until) => until,
                    None => {
                        let timeout = waiting::run_timeout(&api, slug, &run.to_string()).await;
                        let until = Instant::now() + timeout + waiting::GRACE;
                        *held.pending.until.insert((until, timeout))
                    }
                };
                let past = Instant::now() >= until;
                return Ok(held.pending.wait(&now.status, past, timeout));
            }
            // GitHub re-runs every failed job of a run: those that failed since count too.
            // Unless GitHub lists all its jobs, they are judged again, which then says so.
            let failed = crate::fix_main::all_failed_jobs(creds, slug, run.get()).await?;
            let judged = |id: u64| held.record.jobs.iter().any(|job| job.job.get() == id);
            changed |= failed.is_none_or(|failed| failed.iter().any(|(id, _)| !judged(*id)));
        }
        if changed {
            let name = &held.pending.checks[0].name;
            let note = format!("checking which jobs failed before re-running `{name}`");
            self.held = None;
            return Ok(FlakeRerun::Waiting(note));
        }
        let Some(Held {
            pending,
            record,
            logs,
        }) = self.held.take()
        else {
            return Ok(FlakeRerun::No);
        };
        // Without its comment, a restart would re-run the head again; and when the step is paused
        // before it knows whether GitHub took the comment, a CI fix is next.
        self.judged = pending.checks;
        let endpoint = format!("repos/{slug}/issues/{number}/comments");
        let body = json!({ "body": record.comment(&creds.host, slug) });
        let posted = retry_transient(Repeat::IfUnsent, || {
            api.rest("POST", &endpoint, Some(&body))
        })
        .await;
        let Some(comment) = posted.ok().and_then(|comment| comment["id"].as_u64()) else {
            return Ok(FlakeRerun::No);
        };
        let kept = self.saved.insert(Kept {
            record,
            comment,
            asked: false,
            told: false,
        });
        let mut started = BTreeSet::new();
        for (&run, &attempt) in &runs {
            if start_run(&api, slug, run, attempt).await {
                started.insert(run);
            }
        }
        let whole = started.len() == runs.len();
        let mut part = kept.record.clone();
        part.jobs.retain(|job| started.contains(&job.run));
        part.tests
            .retain(|test| part.jobs.iter().any(|job| job.job == test.job));
        kept.asked = !part.tests.is_empty();
        if kept.asked {
            kept.record = part;
        } else {
            kept.record.outcome = Some(Outcome::NotStarted);
        }
        if !(kept.asked && whole) {
            // A comment GitHub doesn't edit only says less: a restarted step looks again.
            let _ = edit(&api, &creds.host, slug, comment, &kept.record).await;
        }
        if !kept.asked {
            return Ok(FlakeRerun::No);
        }
        let why = format!(
            "only on tests that look unrelated to this pull request's change: {}",
            listed(&kept.record.tests)
        );
        let jobs = logs
            .iter()
            .filter(|(check, _)| check.job.is_some_and(|(run, _)| started.contains(&run)))
            .map(|(check, _)| check.reran(why.clone()))
            .collect();
        self.first = logs
            .into_iter()
            .map(|(check, log)| (check.name_hash, log))
            .collect();
        Ok(FlakeRerun::Reran(jobs))
    }

    /// What came of the re-run by now, which its comment then says too.
    pub(crate) async fn look(&mut self, creds: &GithubCredentials, slug: &str) -> Result<Looked> {
        let Some(kept) = &mut self.saved else {
            return Ok(Looked::Nothing);
        };
        let host = &creds.host;
        if let Some(outcome) = kept.record.outcome {
            if outcome != Outcome::Passed || kept.told {
                return Ok(Looked::Nothing);
            }
            kept.told = true;
            let notes = kept.record.flaky_notes(host, slug);
            return Ok(Looked::Passed { notes, new: false });
        }
        let api = GhApi::new(creds.clone());
        let mut again = BTreeMap::new();
        let (mut failed, mut not_started) = (false, false);
        for (run, attempt) in runs_of(&kept.record) {
            let now = RunNow::read(&api, slug, run).await?;
            if now.attempt <= attempt {
                not_started |= now.completed() && !kept.asked;
                continue;
            }
            let jobs = crate::fix_main::run_jobs(creds, slug, run.get()).await?;
            for job in kept.record.jobs.iter().filter(|job| job.run == run) {
                let rerun = jobs.iter().find(|(id, name, _)| {
                    *id != job.job.get() && sha256_hex(name.as_bytes()) == job.name_hash
                });
                let conclusion = rerun.and_then(|(_, _, conclusion)| conclusion.as_deref());
                match (rerun, conclusion) {
                    (Some((id, _, _)), Some("success")) => {
                        again.insert(job.job, NonZeroU64::new(*id));
                    }
                    (_, Some("failure" | "timed_out" | "startup_failure")) => failed = true,
                    // The step re-runs a cancelled job, or waits for a person.
                    (_, Some("cancelled")) => {}
                    _ => failed |= now.completed(),
                }
            }
        }
        let outcome = if not_started {
            Outcome::NotStarted
        } else if failed {
            Outcome::Failed
        } else if again.len() == kept.record.jobs.len() {
            Outcome::Passed
        } else {
            return Ok(Looked::Nothing);
        };
        let mut record = kept.record.clone();
        record.outcome = Some(outcome);
        for job in &mut record.jobs {
            job.again = again.get(&job.job).copied().flatten();
        }
        // The next look tries again when GitHub fails for a moment. What it refuses to edit
        // stays as it is: the card and the feed still say what came of the re-run.
        if let Err(error) = edit(&api, host, slug, kept.comment, &record).await
            && Stop::of(&error).is_some()
        {
            return Err(error.context("saying what came of the re-run in its comment"));
        }
        kept.record = record;
        kept.told = true;
        Ok(match outcome {
            Outcome::Passed => Looked::Passed {
                notes: kept.record.flaky_notes(host, slug),
                new: true,
            },
            Outcome::Failed => Looked::Failed,
            Outcome::NotStarted => {
                let jobs = kept.record.jobs.iter();
                Looked::NotStarted(jobs.map(|job| job.check.clone()).collect())
            }
        })
    }

    /// Gives each of `failures` whose job the step re-ran the log of its first run too, read
    /// from GitHub again after a restart.
    pub(crate) async fn add_first_logs(
        &mut self,
        creds: &GithubCredentials,
        slug: &str,
        failures: &mut [(FailedCheck, CiLog)],
    ) {
        let Some(kept) = &self.saved else { return };
        if kept.record.outcome == Some(Outcome::NotStarted) {
            return;
        }
        for (check, log) in failures {
            let Some(job) = kept.record.jobs.iter().find(|job| {
                job.name_hash == check.name_hash && check.job.is_some_and(|(_, id)| id != job.job)
            }) else {
                continue;
            };
            let known = self.first.iter().find(|(hash, _)| *hash == job.name_hash);
            let first = match known {
                Some((_, log)) => Some(log.clone()),
                None => job_log_now(creds, slug, job.job.get()).await.ok().flatten(),
            };
            if let (None, Some(first)) = (known, &first) {
                self.first.push((job.name_hash.clone(), first.clone()));
            }
            log.first_run = first.map(Box::new);
        }
    }
}

/// Edits comment `comment` to say what `record` does now.
async fn edit(
    api: &GhApi,
    host: &str,
    slug: &str,
    comment: u64,
    record: &UnrelatedRerun,
) -> Result<()> {
    let endpoint = format!("repos/{slug}/issues/comments/{comment}");
    let body = json!({ "body": record.comment(host, slug) });
    retry_transient(Repeat::Safe, || api.rest("PATCH", &endpoint, Some(&body)))
        .await
        .map(drop)
}

impl UnrelatedRerun {
    /// The jobs it re-ran, by their checks' names, as a step keeps them: none when GitHub
    /// didn't re-run them.
    pub(crate) fn reran(&self) -> Vec<(String, CiRerun)> {
        if self.outcome == Some(Outcome::NotStarted) {
            return Vec::new();
        }
        let why = format!(
            "only on tests that look unrelated to this pull request's change: {}",
            listed(&self.tests)
        );
        self.jobs
            .iter()
            .map(|job| {
                let rerun = CiRerun {
                    job: Some((job.run, job.job)),
                    why: why.clone(),
                    flake: false,
                    step_timeout: false,
                };
                (job.check.clone(), rerun)
            })
            .collect()
    }
}

/// The failed tests as a reason names them.
fn listed(tests: &[UnrelatedFailure]) -> String {
    let names: BTreeMap<&str, bool> = tests
        .iter()
        .map(|test| (test.id.as_str(), test.timed_out))
        .collect();
    let mut shown: Vec<String> = names
        .iter()
        .take(10)
        .map(|(id, timed_out)| {
            let how = if *timed_out { " (timed out)" } else { "" };
            format!("`{id}`{how}")
        })
        .collect();
    if names.len() > shown.len() {
        shown.push(format!("{} more", names.len() - shown.len()));
    }
    shown.join(", ")
}

/// Each run of `record`'s jobs, with the attempt they failed in.
fn runs_of(record: &UnrelatedRerun) -> BTreeMap<NonZeroU64, u64> {
    let jobs = record.jobs.iter();
    jobs.map(|job| (job.run, job.attempt)).collect()
}

/// A workflow run as GitHub has it now.
struct RunNow {
    status: String,
    attempt: u64,
    workflow_id: Option<u64>,
    /// The path of its workflow's file.
    path: String,
}

impl RunNow {
    async fn read(api: &GhApi, slug: &str, run: NonZeroU64) -> Result<Self> {
        let endpoint = format!("repos/{slug}/actions/runs/{run}");
        let found = retry_transient(Repeat::Safe, || api.rest("GET", &endpoint, None))
            .await
            .context("reading the failed jobs' run")?;
        let path = found["path"].as_str().unwrap_or_default();
        Ok(Self {
            status: found["status"]
                .as_str()
                .context("GitHub didn't say whether the failed jobs' run completed")?
                .to_owned(),
            attempt: found["run_attempt"]
                .as_u64()
                .context("GitHub didn't say which attempt the failed jobs' run is")?,
            workflow_id: found["workflow_id"].as_u64(),
            // GitHub may give the ref it ran from after the path: `ci.yml@main`.
            path: path.split('@').next().unwrap_or_default().to_owned(),
        })
    }

    fn completed(&self) -> bool {
        self.status == "completed"
    }
}

/// Re-runs the failed jobs of `run`, whose attempt was `attempt`: whether GitHub runs them
/// again, by this request or another's.
async fn start_run(api: &GhApi, slug: &str, run: NonZeroU64, attempt: u64) -> bool {
    let endpoint = format!("repos/{slug}/actions/runs/{run}/rerun-failed-jobs");
    let asked = retry_transient(Repeat::IfUnsent, || api.rest("POST", &endpoint, None)).await;
    let Err(error) = asked else { return true };
    crate::fix_main::already_running(&format!("{error:#}"))
        || RunNow::read(api, slug, run)
            .await
            .is_ok_and(|now| now.attempt > attempt || !now.completed())
}

/// The re-run of the failed jobs of the runs of `logs`' checks, with every failed job's log,
/// when all look unrelated to what `head` of `branch` changes. Fails, saying why, when a CI fix
/// should look at them.
async fn gather(
    repo: &Repo,
    creds: &GithubCredentials,
    branch: &str,
    head: &str,
    mut logs: Vec<(FailedCheck, CiLog)>,
) -> Result<(UnrelatedRerun, Vec<(FailedCheck, CiLog)>)> {
    let api = GhApi::new(creds.clone());
    let slug = &repo.slug;
    let mut runs = BTreeMap::new();
    for (check, _) in &logs {
        let (run, _) = check
            .job
            .context("a failed check isn't a GitHub Actions job")?;
        runs.insert(run, None);
    }
    for (run, now) in &mut runs {
        let failed = crate::fix_main::all_failed_jobs(creds, slug, run.get()).await?;
        for (id, name) in failed.context("GitHub didn't list all jobs of a failed run")? {
            let id = NonZeroU64::new(id).context("GitHub gave a failed job no ID")?;
            if logs.iter().any(|(check, _)| check.job == Some((*run, id))) {
                continue;
            }
            let Some(log) = job_log_now(creds, slug, id.get()).await? else {
                bail!("the log of `{}` couldn't be read", plain_words(&name));
            };
            let check = FailedCheck {
                name: shown_name(&name),
                name_hash: sha256_hex(name.as_bytes()),
                job: Some((*run, id)),
                build: None,
                millis: None,
                kept: None,
            };
            logs.push((check, log));
        }
        *now = Some(RunNow::read(&api, slug, *run).await?);
    }
    // Most failures are told by their logs alone, before anything more is read.
    {
        let judged: Vec<FailedJob<'_>> = logs
            .iter()
            .map(|(check, log)| FailedJob {
                check,
                log,
                windows: false,
                main: None,
            })
            .collect();
        let nothing = Tree {
            files: &BTreeSet::new(),
            read: &|_| None,
        };
        match decide(&judged, Some(&["-".to_owned()]), &nothing) {
            Decision::Model(Why::MainUnread { .. }) => {}
            Decision::Model(why) => bail!("{why}"),
            Decision::Unrelated(_) => bail!("main's results weren't read"),
        }
    }
    let through = logs.iter().any(|(check, _)| check.name.contains(" / "));
    let calls = if through {
        creds.workflow_calls(slug).await?
    } else {
        Vec::new()
    };
    let mut main: BTreeMap<u64, Option<Vec<CiTests>>> = BTreeMap::new();
    // Each job's system and workflow, in the logs' order.
    let mut ran = Vec::new();
    let mut jobs = Vec::new();
    for (check, _) in &logs {
        let (run, id) = check
            .job
            .context("a failed check isn't a GitHub Actions job")?;
        let now = runs[&run].as_ref().context("the run wasn't read")?;
        let job = rest(&api, &format!("repos/{slug}/actions/jobs/{id}")).await?;
        let labels = job["labels"].as_array().filter(|labels| !labels.is_empty());
        let labels = labels.context("GitHub didn't say which system a failed job ran on")?;
        let windows = on_windows(labels)?;
        let file = Job::resolve(&now.path, &check.name, &calls).workflow;
        let workflow = if file == now.path {
            now.workflow_id
        } else {
            let file = file.rsplit('/').next().unwrap_or_default();
            rest(&api, &format!("repos/{slug}/actions/workflows/{file}")).await?["id"].as_u64()
        };
        let workflow = workflow.context("GitHub didn't name a failed job's workflow")?;
        if let Entry::Vacant(unread) = main.entry(workflow) {
            unread.insert(main_tests(repo, creds, workflow).await?);
        }
        ran.push((windows, workflow));
        ensure!(
            check.name.chars().count() <= MAX_NAME,
            "a failed job's name is too long"
        );
        jobs.push(UnrelatedJob {
            check: check.name.clone(),
            name_hash: check.name_hash.clone(),
            run,
            job: id,
            attempt: now.attempt,
            again: None,
        });
    }
    let remote = creds.fetch_pr_branch(repo, branch).await?;
    ensure!(remote == head, "the pull request's head moved");
    let path = repo.path.clone();
    let base = format!("refs/remotes/origin/{}", repo.branch);
    let of = head.to_owned();
    let (decision, logs) = tokio::task::spawn_blocking(move || {
        let judged: Vec<FailedJob<'_>> = logs
            .iter()
            .zip(&ran)
            .map(|((check, log), (windows, workflow))| FailedJob {
                check,
                log,
                windows: *windows,
                main: main[workflow].as_deref(),
            })
            .collect();
        let decision = decide_at(&path, &base, &of, &judged);
        drop(judged);
        decision.map(|decision| (decision, logs))
    })
    .await
    .context("judging the failed tests")??;
    let tests = match decision {
        Decision::Unrelated(tests) => tests,
        Decision::Model(why) => bail!("{why}"),
    };
    ensure!(
        tests.len() <= MAX_TESTS,
        "more than {MAX_TESTS} tests failed at once"
    );
    let record = UnrelatedRerun {
        head: head.to_owned(),
        tests: placed(&tests, &logs),
        jobs,
        outcome: None,
    };
    // Every failed test must have a job to name, and the comment must save all of it.
    ensure!(
        record.tests.len() == tests.len()
            && UnrelatedRerun::from_comment(&record.comment(&creds.host, slug)).as_ref()
                == Some(&record),
        "its failed tests couldn't be named in a comment"
    );
    Ok((record, logs))
}

/// Whether a job with runner `labels` ran on Windows. Main's reports tell only Windows from
/// other systems, so its results on Linux would count for a job on macOS, or on a runner whose
/// labels name no system: those fail.
fn on_windows(labels: &[Value]) -> Result<bool> {
    let has = |system: &str| {
        let mut labels = labels.iter().filter_map(Value::as_str);
        labels.any(|label| label.to_ascii_lowercase().contains(system))
    };
    ensure!(
        !has("macos"),
        "main's results don't say how its tests went on macOS"
    );
    let windows = has("windows");
    ensure!(
        windows || has("ubuntu") || has("linux"),
        "the labels of a failed job's runner don't say which system it ran on"
    );
    Ok(windows)
}

async fn rest(api: &GhApi, endpoint: &str) -> Result<Value> {
    retry_transient(Repeat::Safe, || api.rest("GET", endpoint, None)).await
}

/// How each test went on the default branch's latest finished run of `workflow`, from its
/// evidence reports: none when it has none to read. Fails when that run was cancelled: a test
/// may have failed in it, which an older run doesn't tell.
async fn main_tests(
    repo: &Repo,
    creds: &GithubCredentials,
    workflow: u64,
) -> Result<Option<Vec<CiTests>>> {
    let Some((run, cancelled)) = crate::fix_main::last_push(creds, repo, workflow).await? else {
        return Ok(None);
    };
    ensure!(!cancelled, "main's latest finished run was cancelled");
    let target = format!("{}/{}", creds.host, repo.slug);
    let read = async |dir: &Path| evidence::read_tests(dir).await;
    Ok(with_evidence_reports(creds, &target, &run.to_string(), read).await)
}

/// Each of `tests` with the first job whose log names it, not one that has the test already: a
/// test can fail on both systems.
fn placed(tests: &[UnrelatedTest], logs: &[(FailedCheck, CiLog)]) -> Vec<UnrelatedFailure> {
    let mut placed: Vec<UnrelatedFailure> = Vec::new();
    for test in tests {
        let job = logs.iter().find_map(|(check, log)| {
            let (_, job) = check.job?;
            let mut names = false;
            named_failures(log.failure_log(), |name, qualified, _| {
                names |= same_test((&test.id, true), (&name, qualified));
            });
            let taken = placed.iter().any(|p| p.id == test.id && p.job == job);
            (names && !taken).then_some(job)
        });
        if let Some(job) = job {
            placed.push(UnrelatedFailure {
                id: test.id.clone(),
                timed_out: test.timed_out,
                job,
            });
        }
    }
    placed
}

/// [`decide`] of `jobs`, with what `head` changes since `base` and its files, read with git
/// from the clone at `path`.
fn decide_at(path: &Path, base: &str, head: &str, jobs: &[FailedJob<'_>]) -> Result<Decision> {
    let fork = git(path, &["merge-base", base, head])?;
    let fork = String::from_utf8(fork)?;
    let paths = |out: Vec<u8>| -> Result<Vec<String>> {
        let text = String::from_utf8(out).context("a file's name isn't UTF-8")?;
        let paths = text.split('\0').filter(|path| !path.is_empty());
        Ok(paths.map(str::to_owned).collect())
    };
    let changed = paths(git(
        path,
        &[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            fork.trim(),
            head,
        ],
    )?)?;
    let files = paths(git(path, &["ls-tree", "-r", "--name-only", "-z", head])?)?;
    let files: BTreeSet<String> = files.into_iter().collect();
    let blobs = RefCell::new(Some(Blobs::open(path)?));
    let read = |file: &str| {
        let mut blobs = blobs.borrow_mut();
        let text = blobs.as_mut()?.read(head, file);
        match text {
            Ok(text) => text,
            Err(_) => {
                // Its next answer might be of this file.
                *blobs = None;
                None
            }
        }
    };
    let tree = Tree {
        files: &files,
        read: &read,
    };
    Ok(decide(jobs, Some(&changed), &tree))
}

/// Git, in the clone at `path`, without credentials it doesn't need.
fn git_command(path: &Path) -> std::process::Command {
    let mut git = std::process::Command::new("git");
    git.arg("-C")
        .arg(path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    for var in INHERITED_CREDENTIAL_VARS {
        git.env_remove(var);
    }
    git
}

fn git(path: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = git_command(path)
        .args(args)
        .output()
        .context("running git")?;
    ensure!(
        out.status.success(),
        "git {} failed: {}",
        args[0],
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(out.stdout)
}

/// One `git cat-file --batch`, which reads each file without starting git again.
struct Blobs {
    child: Child,
    ask: Option<ChildStdin>,
    answers: BufReader<ChildStdout>,
}

impl Blobs {
    fn open(path: &Path) -> Result<Self> {
        let mut child = git_command(path)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("running git")?;
        let answers = child.stdout.take().context("git gives no output")?;
        Ok(Self {
            ask: child.stdin.take(),
            answers: BufReader::new(answers),
            child,
        })
    }

    /// The text of `file` at `head`: none when it isn't there or isn't text.
    fn read(&mut self, head: &str, file: &str) -> Result<Option<String>> {
        if file.contains('\n') {
            return Ok(None);
        }
        let ask = self.ask.as_mut().context("git takes no input")?;
        writeln!(ask, "{head}:{file}")?;
        ask.flush()?;
        let mut header = String::new();
        self.answers.read_line(&mut header)?;
        ensure!(header.ends_with('\n'), "git stopped");
        // `<id> blob <size>`, or `<name> missing`.
        let mut words = header.trim_end().rsplit(' ');
        let Some(size) = words.next().and_then(|size| size.parse::<usize>().ok()) else {
            return Ok(None);
        };
        let blob = words.next() == Some("blob");
        let mut content = vec![0; size + 1];
        self.answers.read_exact(&mut content)?;
        content.pop();
        Ok(String::from_utf8(content).ok().filter(|_| blob))
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        // It ends once nothing can ask it more.
        drop(self.ask.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_on_macos_is_not_judged_by_mains_results_on_linux() {
        let on = |labels: Value| on_windows(labels.as_array().unwrap()).ok();
        assert_eq!(on(json!(["ubuntu-latest"])), Some(false));
        assert_eq!(on(json!(["self-hosted", "Windows"])), Some(true));
        assert_eq!(on(json!(["macos-15"])), None);
        assert_eq!(on(json!(["self-hosted", "macOS"])), None);
    }

    #[test]
    fn a_job_whose_runner_labels_name_no_system_is_not_judged() {
        let on = |labels: Value| on_windows(labels.as_array().unwrap()).ok();
        assert_eq!(on(json!(["self-hosted", "build-01"])), None);
        assert_eq!(on(json!(["self-hosted", "Linux", "build-01"])), Some(false));
        assert_eq!(on(json!(["windows-2025-16core"])), Some(true));
    }
}
