//! Known flakes on a pull request (#3617). Compare whole logs, not the excerpts
//! shown to the model: a single other failure still needs the usual CI fix.

use std::borrow::Cow;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::time::Duration;

use anyhow::{Context, Result};
use data_encoding::BASE64URL_NOPAD;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::unrelated_rerun::UnrelatedLook;
use super::{
    CiLog, CiRerun, FailedCheck, GithubFailure, LOG_TRIES, Rerun, excerpt, failed_test,
    named_failures, setup_step, short_test, waiting, without_failures,
};
use crate::github::{GithubCredentials, Repeat, Repo, retry_transient};
use crate::plan::conventions::{Conventions, FILE};
use crate::tracker::GhApi;

/// How the last line of the comment that saves a re-run starts (see [`SavedFlakes::comment`]).
const MARKER: &str = "<!-- proofkin-flake-rerun: ";

#[derive(Clone, Default)]
pub(crate) struct KnownFlakes {
    /// Test id to the issues or convention that named it.
    tests: BTreeMap<String, BTreeSet<String>>,
    /// The known flakes the logs name, as they name them, less those that name another
    /// failure too.
    left: BTreeSet<String>,
}

impl KnownFlakes {
    /// The jobs to re-run when `failures` are only known flakes, except those of the issues
    /// the pull request `closes`.
    async fn check(
        &mut self,
        repo: &Repo,
        creds: &GithubCredentials,
        closes: &[String],
        failures: &[(&FailedCheck, &CiLog)],
    ) -> Result<Vec<(String, CiRerun)>> {
        let names_a_test = failures.iter().any(|(check, log)| {
            check.on_actions()
                && log
                    .failure_log()
                    .lines()
                    .any(|line| failed_test(&excerpt::own_text(line)).is_some())
        });
        if self.tests.is_empty() && !names_a_test {
            return Ok(Vec::new());
        }
        let mut known = Self::default();
        // Conventions that can't be read name no flakes; the open issues still do.
        if let Some(conventions) = Conventions::read(&repo.path).ok().flatten() {
            for id in conventions.flaky {
                known.tests.entry(id).or_default().insert(FILE.to_owned());
            }
        }
        let issues = retry_transient(Repeat::Safe, || {
            crate::fix_main::flaky_tests(creds, &repo.slug, closes)
        })
        .await?;
        for (number, tests) in issues {
            for id in tests {
                known
                    .tests
                    .entry(id)
                    .or_default()
                    .insert(format!("#{number}"));
            }
        }
        Ok(self.compare(known, failures))
    }

    fn named(&self, id: &str) -> String {
        let sources: Vec<_> = self.tests[id].iter().map(String::as_str).collect();
        format!("`{id}` ({})", sources.join(", "))
    }

    /// The known tests a failure named `name` is. Cargo test prints a name without its
    /// target, which the one it said it ran (`target`) completes: a test of the same name in
    /// another target isn't the flake.
    fn matching(&self, name: &str, qualified: bool, target: Option<&str>) -> Vec<String> {
        let ids: Vec<String> = if qualified {
            vec![name.to_owned()]
        } else {
            let short = short_test(name);
            let full = target.map(|target| format!("{target}::{short}"));
            let bare = (!short.contains("::")).then_some(short);
            full.into_iter().chain(bare).collect()
        };
        ids.into_iter()
            .filter(|id| self.tests.contains_key(id))
            .collect()
    }

    /// Keep only flakes seen on this head, including the ones that prompted a re-run
    /// if it now fails differently. A closed issue no longer protects a test.
    fn compare(
        &mut self,
        mut known: Self,
        failures: &[(&FailedCheck, &CiLog)],
    ) -> Vec<(String, CiRerun)> {
        let mut jobs = Vec::new();
        if known.tests.is_empty() {
            *self = known;
            return jobs;
        }
        let mut seen = BTreeSet::new();
        let mut left = BTreeSet::new();
        let mut other = BTreeSet::new();
        let mut only_flakes = true;
        let first_run = failures
            .first()
            .and_then(|(check, _)| check.job)
            .map(|(run, _)| run);
        for (check, log) in failures {
            let Some((run, _)) = check.job else {
                only_flakes = false;
                continue;
            };
            let mut matched = BTreeSet::new();
            let complete = named_failures(log.failure_log(), |name, qualified, target| {
                let ids = known.matching(&name, qualified, target);
                if ids.is_empty() {
                    only_flakes = false;
                    other.insert(name);
                } else {
                    left.insert(name);
                    matched.extend(ids);
                }
            });
            // The evidence report lists only the failed tests, not a failed gate beside them.
            only_flakes &= complete && log.whole.is_some();
            // GitHub re-runs a workflow's failed jobs together.
            if only_flakes && first_run == Some(run) {
                let what = if matched.len() == 1 {
                    "a known flake"
                } else {
                    "known flakes"
                };
                let tests = matched
                    .iter()
                    .map(|id| known.named(id))
                    .collect::<Vec<_>>()
                    .join(", ");
                let (name, mut rerun) = check.reran(format!("only on {what}: {tests}"));
                rerun.flake = true;
                jobs.push((name, rerun));
            }
            seen.extend(matched);
        }
        known
            .tests
            .retain(|id, _| seen.contains(id) || self.tests.contains_key(id));
        known.left = left.difference(&other).cloned().collect();
        *self = known;
        if !only_flakes {
            jobs.clear();
        }
        jobs
    }

    /// Known flakes select no tests to run or to recommend to the model, which leaves them
    /// alone. The original diagnostic log stays intact.
    pub(crate) fn for_fix<'a>(&self, log: &'a str) -> Cow<'a, str> {
        without_failures(log, &self.left)
    }

    pub(crate) fn guidance(&self) -> String {
        if self.tests.is_empty() {
            return String::new();
        }
        let tests = self
            .tests
            .keys()
            .map(|id| self.named(id))
            .collect::<Vec<_>>();
        format!(
            "\nLeave these known flaky tests alone. Do not change them, skip them, delete \
             them, add retries or raise their timeouts, even if they failed again. Look for \
             the cause in the pull request's changes.\n{}",
            crate::boundary::wrap("Known flaky tests", &tests.join("\n"))
        )
    }
}

/// What a head's failed checks get for their known flakes.
pub(crate) enum FlakeRerun {
    /// No re-run: other tests failed, or the run was re-run before.
    No,
    /// GitHub re-runs these jobs.
    Reran(Vec<(String, CiRerun)>),
    /// GitHub re-runs them only once their run completes.
    Waiting(String),
    /// The run of some goes on, and GitHub gives no log of them until it completes, or it
    /// didn't say which step they failed in (#4364).
    ForLog(String),
    /// Their run doesn't complete without a person.
    Person(String),
}

/// A re-run to ask GitHub for once the run of the failed `checks` completes.
pub(super) struct Pending {
    pub(super) checks: Vec<FailedCheck>,
    pub(super) jobs: Vec<(String, CiRerun)>,
    /// Until when it waits, and its workflow's timeout: read once the run is found unfinished.
    pub(super) until: Option<(Instant, Duration)>,
}

impl Pending {
    /// What it waits for while its run has `status`: a person once it is `past` its deadline.
    pub(super) fn wait(&self, status: &str, past: bool, timeout: Duration) -> FlakeRerun {
        let name = &self.checks[0].name;
        if status == "waiting" {
            return FlakeRerun::Person(format!(
                "a person to approve or reject the deployment the run of failed check `{name}` \
                 waits for: it re-runs `{name}` once that run completes"
            ));
        }
        if past {
            let timeout =
                crate::check_history::span(u64::try_from(timeout.as_millis()).unwrap_or(0));
            return FlakeRerun::Person(format!(
                "a person to look at the run of failed check `{name}`, which didn't complete \
                 within its workflow's timeout ({timeout}): it re-runs `{name}` once that run \
                 completes"
            ));
        }
        FlakeRerun::Waiting(format!(
            "waiting for the other jobs to finish before re-running `{name}`"
        ))
    }
}

/// The known flakes of a head and their one free re-run, kept across the step's looks so
/// that a look at a re-run that waits reads only its run, without a model slot.
#[derive(Default)]
pub(crate) struct FlakeReruns {
    pub(crate) known: KnownFlakes,
    /// The head's re-run of failures that look unrelated to its change (#4664).
    pub(crate) unrelated: UnrelatedLook,
    pending: Option<Pending>,
    /// The attempts that get no free re-run.
    judged: Vec<FailedCheck>,
    /// The logs read of a head no CI fix is left for, until its failures are judged.
    logs: Vec<(FailedCheck, CiLog)>,
    /// The unfinished runs its other logs wait for, each with until when and its workflow's
    /// timeout.
    going: BTreeMap<NonZeroU64, (Instant, Duration)>,
    /// The looks at a head no CI fix is left for that found no log, though no run goes on, or
    /// couldn't read a failed job's steps.
    looks: u32,
    /// The stalled head's job log can explain its failure even without another fix round.
    pub(crate) ci_rustc: Option<String>,
}

pub(crate) fn same_attempts(one: &[FailedCheck], other: &[FailedCheck]) -> bool {
    !one.is_empty()
        && one.len() == other.len()
        && one
            .iter()
            .all(|check| other.iter().any(|o| o.same_attempt(check)))
}

impl FlakeReruns {
    pub(crate) fn judged(&self, checks: &[FailedCheck]) -> bool {
        same_attempts(&self.judged, checks)
    }

    pub(crate) fn judge(&mut self, checks: &[FailedCheck]) {
        self.judged = checks.to_vec();
        self.pending = None;
        self.logs.clear();
    }

    /// GitHub re-runs `jobs`: a later wait for their runs gets the workflow's whole timeout.
    pub(crate) fn reran(&mut self, jobs: &[(String, CiRerun)]) {
        for (run, _) in jobs.iter().filter_map(|(_, rerun)| rerun.job) {
            self.going.remove(&run);
        }
    }

    /// A CI fix of `checks` ended: if it couldn't tell whether they are flakes, no later look
    /// tries to either.
    pub(crate) fn settle(&mut self, checks: &[FailedCheck]) {
        if self.judged.is_empty() {
            self.judge(checks);
        }
    }

    pub(crate) fn waits_for(&self, checks: &[FailedCheck]) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| same_attempts(&pending.checks, checks))
    }

    /// A person's Retry asks for a CI fix now, not for the re-run that waits.
    pub(crate) fn asked(&mut self) {
        self.unrelated.asked();
        self.judged = self
            .pending
            .take()
            .map(|pending| pending.checks)
            .unwrap_or_default();
    }

    /// The jobs to re-run for `failures`, if they are only known flakes ([`Self::hold`]).
    pub(crate) async fn classify(
        &mut self,
        repo: &Repo,
        creds: &GithubCredentials,
        closes: &[String],
        failures: &[(&FailedCheck, &CiLog)],
    ) -> Result<Vec<(String, CiRerun)>> {
        self.known.check(repo, creds, closes, failures).await
    }

    /// `jobs`, of failed `checks`, wait to be re-run ([`Self::rerun`]). A wait for their run
    /// that began for its logs goes on, with no new timeout.
    pub(crate) fn hold(&mut self, checks: &[FailedCheck], jobs: Vec<(String, CiRerun)>) {
        let run = |checks: &[FailedCheck]| checks[0].job.map(|(run, _)| run);
        let until = self
            .pending
            .take()
            .filter(|pending| run(&pending.checks) == run(checks))
            .and_then(|pending| pending.until)
            .or_else(|| run(checks).and_then(|run| self.going.get(&run).copied()));
        self.pending = Some(Pending {
            checks: checks.to_vec(),
            jobs,
            until,
        });
    }

    /// Re-runs the jobs that wait, once their run completed.
    pub(crate) async fn rerun(
        &mut self,
        repo: &Repo,
        creds: &GithubCredentials,
    ) -> Result<FlakeRerun> {
        let Some(pending) = &mut self.pending else {
            return Ok(FlakeRerun::No);
        };
        let first = &pending.checks[0];
        let status = match first.rerun(repo, creds).await? {
            Rerun::Started => {
                let jobs = std::mem::take(&mut pending.jobs);
                self.pending = None;
                return Ok(FlakeRerun::Reran(jobs));
            }
            Rerun::AlreadyTried => {
                let checks = std::mem::take(&mut pending.checks);
                self.judge(&checks);
                return Ok(FlakeRerun::No);
            }
            Rerun::Waiting(status) => status,
        };
        let (until, timeout) = match pending.until {
            Some(until) => until,
            None => {
                let (run, _) = first.job.context("this check has no GitHub Actions run")?;
                let api = GhApi::new(creds.clone());
                let timeout = waiting::run_timeout(&api, &repo.slug, &run.to_string()).await;
                *pending
                    .until
                    .insert((Instant::now() + timeout + waiting::GRACE, timeout))
            }
        };
        Ok(pending.wait(&status, Instant::now() >= until, timeout))
    }

    /// Whether `run` goes on by itself, within its workflow's timeout: not one that waits for
    /// a person to approve a deployment. If GitHub doesn't say, it is as it last was.
    async fn goes_on(&mut self, api: &GhApi, slug: &str, run: NonZeroU64) -> bool {
        let status = waiting::run_status(api, slug, run).await;
        let until = match (status.as_deref(), self.going.get(&run)) {
            (Some("completed" | "waiting"), _) => {
                self.going.remove(&run);
                return false;
            }
            (None, None) => return false,
            (_, Some((until, _))) => *until,
            (Some(_), None) => {
                let timeout = waiting::run_timeout(api, slug, &run.to_string()).await;
                let until = Instant::now() + timeout + waiting::GRACE;
                self.going.insert(run, (until, timeout));
                until
            }
        };
        Instant::now() < until
    }

    /// What the logs of `unread` checks on `head` wait for, if the run of any goes on.
    async fn run_wait(
        &mut self,
        api: &GhApi,
        slug: &str,
        head: &str,
        unread: &[&FailedCheck],
    ) -> Option<String> {
        let mut runs = BTreeMap::new();
        for (run, _) in unread.iter().filter_map(|check| check.job) {
            if let Entry::Vacant(unknown) = runs.entry(run) {
                unknown.insert(self.goes_on(api, slug, run).await);
            }
        }
        let going: Vec<_> = unread
            .iter()
            .copied()
            .filter(|check| check.job.is_some_and(|(run, _)| runs[&run]))
            .collect();
        (!going.is_empty()).then(|| waiting::for_log(&going, head))
    }

    /// The free re-run of `checks` on `head`, which no CI fix is left for: of known flakes, and
    /// of failures of GitHub's or in a job's setup (#4364). It needs no model, so it tries the
    /// jobs' own logs once a look: while the run of one it can't read goes on, then for
    /// [`LOG_TRIES`] looks at most. Checks of which one was `reran` before get no other re-run,
    /// but their logs still wait for a run that goes on.
    pub(crate) async fn rerun_unasked(
        &mut self,
        repo: &Repo,
        creds: &GithubCredentials,
        closes: &[String],
        head: &str,
        checks: &[FailedCheck],
        reran: bool,
    ) -> Result<FlakeRerun> {
        if reran {
            self.pending = None;
        }
        if !self.waits_for(checks) {
            self.logs
                .retain(|(read, _)| checks.iter().any(|check| check.same_attempt(read)));
            let mut unread = Vec::new();
            for check in checks {
                if self.logs.iter().any(|(read, _)| read.same_attempt(check)) {
                    continue;
                }
                match check.own_log(repo, creds).await {
                    Some(log) => self.logs.push((check.clone(), log)),
                    None => unread.push(check),
                }
            }
            self.ci_rustc = self.logs.iter().find_map(|(_, log)| log.rustc.clone());
            if !checks.iter().all(FailedCheck::on_actions) {
                self.judge(checks);
                return Ok(FlakeRerun::No);
            }
            let api = GhApi::new(creds.clone());
            let slug = &repo.slug;
            if let Some(what) = self.run_wait(&api, slug, head, &unread).await {
                return Ok(FlakeRerun::ForLog(what));
            }
            if reran {
                self.judge(checks);
                return Ok(FlakeRerun::No);
            }
            let mut unsaid = Vec::new();
            for check in unread {
                // The run may have completed since the first try.
                let mut log = check.own_log(repo, creds).await;
                if log.is_none() {
                    log = match check.github_log(&api, slug).await {
                        Ok(log) => log,
                        Err(_) => {
                            unsaid.push(check.name.clone());
                            continue;
                        }
                    };
                }
                let Some(log) = log else {
                    self.looks += 1;
                    if self.looks >= LOG_TRIES {
                        self.judge(checks);
                    }
                    return Ok(FlakeRerun::No);
                };
                if self.ci_rustc.is_none() {
                    self.ci_rustc.clone_from(&log.rustc);
                }
                self.logs.push((check.clone(), log));
            }
            let no_log = !unsaid.is_empty();
            for (check, log) in &mut self.logs {
                if log.github_failure.is_none()
                    && let Some((_, job)) = check.job
                {
                    match setup_step::read(&api, slug, &job.to_string()).await {
                        Ok(why) => log.github_failure = why.map(GithubFailure::Said),
                        Err(_) => unsaid.push(check.name.clone()),
                    }
                }
            }
            if !unsaid.is_empty() {
                self.looks += 1;
                if self.looks < LOG_TRIES {
                    return Ok(FlakeRerun::ForLog(format!(
                        "GitHub to say in which step {} failed",
                        crate::worktree::conflicts_named(&unsaid)
                    )));
                }
                if no_log {
                    self.judge(checks);
                    return Ok(FlakeRerun::No);
                }
            }
            let mut jobs = Vec::new();
            let mut others = Vec::new();
            let causes: Vec<_> = self
                .logs
                .iter()
                .filter(|(_, log)| log.github_failure.is_some())
                .map(|(check, _)| check)
                .collect();
            for check in checks {
                let read = self.logs.iter().find(|(read, _)| read.same_attempt(check));
                let (_, log) = read.context("a failed check has no log")?;
                match &log.github_failure {
                    Some(why) => jobs.push(check.reran_for_github(why)),
                    None if check.follows(log, &causes) => jobs.push(check.reran_after()),
                    None => others.push((check, log)),
                }
            }
            if !others.is_empty() {
                // It gives only the re-runs of its first check's run: put those of the run that
                // GitHub re-runs now, that of `checks[0]`, first.
                others.sort_by_key(|(check, _)| !check.same_run(&checks[0]));
                let flakes = self.known.check(repo, creds, closes, &others).await?;
                if flakes.is_empty() {
                    self.judge(checks);
                    return Ok(FlakeRerun::No);
                }
                jobs.extend(flakes);
            }
            // GitHub re-runs one run's failed jobs together; another run's get their own look.
            let run = |job: Option<(NonZeroU64, NonZeroU64)>| job.map(|(run, _)| run);
            jobs.retain(|(_, rerun)| run(rerun.job) == run(checks[0].job));
            self.logs.clear();
            self.hold(checks, jobs);
        }
        self.rerun(repo, creds).await
    }

    /// Takes in what the step saved of a re-run before it restarted.
    pub(crate) fn restore(&mut self, saved: &SavedFlakes) {
        for (id, sources) in &saved.tests {
            self.known
                .tests
                .entry(id.clone())
                .or_default()
                .extend(sources.iter().cloned());
        }
    }
}

/// The re-run of jobs that failed on `head` only on known flakes, as the step saves it on the
/// pull request: after a restart, a CI fix of what fails next still leaves those tests alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedFlakes {
    pub(crate) head: String,
    jobs: Vec<SavedJob>,
    tests: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SavedJob {
    check: String,
    run: NonZeroU64,
    job: NonZeroU64,
    why: String,
}

impl SavedFlakes {
    /// The re-run of those of `jobs` that failed only on `known` flakes; none if none did.
    pub(crate) fn of(head: &str, jobs: &[(String, CiRerun)], known: &KnownFlakes) -> Option<Self> {
        let jobs: Vec<_> = jobs
            .iter()
            .filter(|(_, rerun)| rerun.flake)
            .filter_map(|(check, rerun)| {
                let (run, job) = rerun.job?;
                Some(SavedJob {
                    check: check.clone(),
                    run,
                    job,
                    why: rerun.why.clone(),
                })
            })
            .collect();
        (!jobs.is_empty()).then(|| Self {
            head: head.to_owned(),
            jobs,
            tests: known.tests.clone(),
        })
    }

    pub(crate) fn jobs(&self) -> impl Iterator<Item = (String, CiRerun)> + '_ {
        self.jobs.iter().map(|saved| {
            let rerun = CiRerun {
                job: Some((saved.run, saved.job)),
                why: saved.why.clone(),
                flake: true,
                step_timeout: false,
            };
            (saved.check.clone(), rerun)
        })
    }

    /// The re-run the step's comment `body` saves, in its last line.
    pub(crate) fn from_comment(body: &str) -> Option<Self> {
        let encoded = body
            .lines()
            .last()?
            .strip_prefix(MARKER)?
            .strip_suffix(" -->")?;
        let bytes = BASE64URL_NOPAD.decode(encoded.as_bytes()).ok()?;
        let saved: Self = serde_json::from_slice(&bytes).ok()?;
        let head = &saved.head;
        let commit = matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit());
        let plain = |text: &str| !text.trim().is_empty() && !text.contains(char::is_control);
        let named = saved
            .jobs
            .iter()
            .all(|job| plain(&job.check) && plain(&job.why))
            && saved.tests.iter().all(|(id, sources)| {
                crate::fix_main::test_id(id) && sources.iter().all(|source| plain(source))
            });
        (commit && named).then_some(saved)
    }

    /// The step's comment on the pull request that says what it re-ran, `note`, and saves it
    /// in its last line.
    pub(crate) fn comment(&self, note: &str) -> String {
        let json = serde_json::to_vec(self).expect("a re-run serializes");
        let mut note = note.to_owned();
        if let Some(first) = note.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        format!("{note}.\n\n{MARKER}{} -->", BASE64URL_NOPAD.encode(&json))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "d38eed2f0c1b2a3948576a6b5c4d3e2f1a0b9c8d";

    fn failed() -> FailedCheck {
        let mut check = FailedCheck::named("test");
        check.job = Some((1_u64.try_into().unwrap(), 2_u64.try_into().unwrap()));
        check
    }

    fn known(ids: &[&str]) -> KnownFlakes {
        let sources = BTreeSet::from(["#42".to_owned()]);
        let tests = ids.iter().map(|id| ((*id).to_owned(), sources.clone()));
        KnownFlakes {
            tests: tests.collect(),
            left: BTreeSet::new(),
        }
    }

    fn reruns(log: &str, id: &str) -> bool {
        let log = CiLog::read(log, "the failed job's log", 1);
        !KnownFlakes::default()
            .compare(known(&[id]), &[(&failed(), &log)])
            .is_empty()
    }

    #[test]
    fn a_new_failure_past_the_reports_excerpt_prevents_a_flake_rerun() {
        let report = format!(
            "TEST FAILED ui::opens\n{}TEST FAILED ui::new",
            "    output\n".repeat(200)
        );
        let log = CiLog::from_report(&report);
        assert!(!log.text.contains("ui::new"));
        let mut flakes = KnownFlakes::default();
        let jobs = flakes.compare(known(&["ui::opens"]), &[(&failed(), &log)]);
        assert!(jobs.is_empty());
        assert!(flakes.guidance().contains("`ui::opens` (#42)"));
    }

    /// The report omits failed gates, so it can't prove that only a flake failed.
    #[test]
    fn a_flake_known_only_from_the_evidence_report_is_left_alone_but_not_rerun() {
        let log = CiLog::from_report("TEST FAILED ui::opens");
        let mut flakes = KnownFlakes::default();
        let jobs = flakes.compare(known(&["ui::opens"]), &[(&failed(), &log)]);
        assert!(jobs.is_empty());
        assert!(flakes.guidance().contains("`ui::opens` (#42)"));
        assert!(reruns("TEST FAILED ui::opens", "ui::opens"));
    }

    #[test]
    fn a_cargo_failure_is_a_known_flake_only_in_the_target_that_ran_it() {
        let ran = |target: &str, name: &str| {
            format!("     Running {target} (target/debug/deps/x-1)\ntest {name} ... FAILED\n")
        };
        for (target, name, id) in [
            ("tests/agents.rs", "reconnects", "agents::reconnects"),
            ("tests\\agents.rs", "reconnects", "agents::reconnects"),
            ("unittests src/lib.rs", "ui::tests::opens", "lib::ui::opens"),
            ("unittests src/main.rs", "tests::opens", "bin::opens"),
            ("tests/ui.rs", "reconnects", "reconnects"),
        ] {
            assert!(reruns(&ran(target, name), id), "{target}: {name}");
        }
        let id = "agents::reconnects";
        assert!(!reruns(&ran("tests/ui.rs", "reconnects"), id));
        assert!(!reruns("test reconnects ... FAILED\n", id));
        // The next target's failures aren't the last one's.
        let docs = "     Running tests/agents.rs (x)\n   Doc-tests app\n\
                    test reconnects ... FAILED\n";
        assert!(!reruns(docs, id));
    }

    #[test]
    fn a_fix_of_mixed_failures_selects_no_test_by_a_known_flake() {
        let log = "TEST FAILED ui::opens\n  output\nTEST FAILED ui::new\n\
                   Running tests/agents.rs (x)\ntest same ... FAILED\n\
                   Running tests/ui.rs (x)\ntest same ... FAILED";
        let read = CiLog::read(log, "the failed job's log", 1);
        let mut flakes = KnownFlakes::default();
        let ids = known(&["ui::opens", "agents::same"]);
        assert!(flakes.compare(ids, &[(&failed(), &read)]).is_empty());
        // `same` also failed in a target where it is no flake.
        let kept = log.replace("TEST FAILED ui::opens\n", "");
        assert_eq!(flakes.for_fix(log), kept);
    }

    #[test]
    fn a_flake_rerun_waits_for_its_run_until_its_deadline_or_an_approval() {
        let pending = Pending {
            checks: vec![failed()],
            jobs: Vec::new(),
            until: None,
        };
        let hour = Duration::from_secs(60 * 60);
        assert!(matches!(
            pending.wait("in_progress", false, hour),
            FlakeRerun::Waiting(note) if note.contains("re-running `test`")
        ));
        assert!(matches!(
            pending.wait("in_progress", true, hour),
            FlakeRerun::Person(why) if why.contains("didn't complete within its workflow's")
        ));
        assert!(matches!(
            pending.wait("waiting", false, hour),
            FlakeRerun::Person(why) if why.contains("approve or reject the deployment")
        ));
    }

    #[test]
    fn a_flake_rerun_saved_in_a_comment_restores_the_tests_to_leave_alone() {
        let log = CiLog::read("TEST FAILED ui::opens", "the failed job's log", 1);
        let mut flakes = KnownFlakes::default();
        let jobs = flakes.compare(known(&["ui::opens"]), &[(&failed(), &log)]);
        let saved = SavedFlakes::of(HEAD, &jobs, &flakes).unwrap();
        let body = saved.comment(&jobs[0].1.note(&jobs[0].0));
        let said = "Re-ran `test`: it failed only on a known flake: `ui::opens` (#42).";
        assert_eq!(body.lines().next(), Some(said));
        let read = SavedFlakes::from_comment(&body).unwrap();
        assert_eq!(read, saved);
        let (name, rerun) = read.jobs().next().unwrap();
        assert_eq!(name, "test");
        assert!(failed().rerun_pending(&rerun));
        let mut restored = FlakeReruns::default();
        restored.restore(&read);
        assert_eq!(restored.known.guidance(), flakes.guidance());
        // A re-run for GitHub's reasons protects no test, so it isn't saved.
        let github = [failed().reran("for GitHub's reasons (Server Error)".to_owned())];
        assert_eq!(SavedFlakes::of(HEAD, &github, &flakes), None);
    }
}
