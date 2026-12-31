//! A check run cancelled on a pull request's head that no other run of its job replaced
//! (#1717, see [`super::CancelledCheck`]): its pull request step re-runs its GitHub Actions job
//! once, through GitHub Actions' "re-run a job" API (see
//! [`crate::github::GithubCredentials::rerun_job`]), and again on a person's Retry. GitHub
//! re-runs a job only once its workflow run has finished: a re-run it refused for that is asked
//! for again then. The step saves each re-run on the pull request, in the comment that says so
//! ([`Saved`]), and reads it back after a restart as it does its rounds' records: neither a
//! later poll nor a restart re-runs the job again. It keeps them by head and job ([`Runs`]):
//! two check runs of one job, as ci.yml's `windows / test-windows` and windows.yml's own
//! `test-windows`, get one re-run between them, and jobs of the same name in different
//! workflows one each. Once GitHub reports the re-run, it counts as any check run does. A
//! re-run cancelled again, a job GitHub refused to re-run and a check that isn't a GitHub
//! Actions job wait for a person.
//!
//! The re-run of a head's failed jobs whose failures look unrelated to the change is saved the
//! same way ([`UnrelatedRerun`]).

use std::collections::HashMap;
use std::num::NonZeroU64;

use data_encoding::BASE64URL_NOPAD;
use serde::{Deserialize, Serialize};

use super::{CancelledCheck, NO_OTHER_RUN};
use crate::github::jobs::Job;

/// How the last line of the comment that saves a re-run starts (see [`Saved::comment`]).
const MARKER: &str = "<!-- proofkin-cancelled-rerun: ";

/// A re-run its step saved on the pull request: on `head`, of the check named `check` (as
/// plain text), whose cancelled check run's job was `job`, and which runs `workflow_job`, when
/// the step could tell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Saved {
    head: String,
    check: String,
    job: NonZeroU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workflow_job: Option<Job>,
}

impl Saved {
    /// The re-run of `check`'s job `job`.
    pub(crate) fn of(check: &CancelledCheck, job: NonZeroU64) -> Self {
        Self {
            head: check.head.clone(),
            check: check.name.clone(),
            job,
            workflow_job: check.workflow_job.clone(),
        }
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
        let named = plain(&saved.check)
            && saved
                .workflow_job
                .as_ref()
                .is_none_or(|job| plain(&job.workflow) && plain(&job.name));
        (commit && named).then_some(saved)
    }

    /// The step's comment on the pull request that says it re-ran `check`'s job, and saves it
    /// in its last line.
    pub(crate) fn comment(&self, check: &CancelledCheck) -> String {
        let json = serde_json::to_vec(self).expect("a re-run serializes");
        format!(
            "Re-ran `{}`: it was cancelled on `{}` {NO_OTHER_RUN}.\n\n{MARKER}{} -->",
            check.name,
            check.short(),
            BASE64URL_NOPAD.encode(&json)
        )
    }
}

/// How the last line of the comment that saves an [`UnrelatedRerun`] starts.
const UNRELATED_MARKER: &str = "<!-- proofkin-unrelated-rerun: ";

/// How many tests a card or the feed names of a re-run; its comment names them all.
const NOTED_TESTS: usize = 10;

/// The one re-run of a head's failed jobs whose failures look unrelated to the pull request's
/// change (#4664). Its step saves it in the last line of a comment before it asks GitHub, and
/// edits that comment with what came of it, so a restart neither re-runs the head again nor
/// comments twice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UnrelatedRerun {
    pub(crate) head: String,
    pub(crate) jobs: Vec<UnrelatedJob>,
    pub(crate) tests: Vec<UnrelatedFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) outcome: Option<Outcome>,
}

/// A failed job of an [`UnrelatedRerun`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UnrelatedJob {
    /// The check's name as shown, and the hash of the one GitHub gives it.
    pub(crate) check: String,
    pub(crate) name_hash: String,
    pub(crate) run: NonZeroU64,
    pub(crate) job: NonZeroU64,
    /// The attempt of the run it failed in.
    pub(crate) attempt: u64,
    /// The job that re-ran it and passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) again: Option<NonZeroU64>,
}

/// A test that failed in job `job` of an [`UnrelatedRerun`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UnrelatedFailure {
    pub(crate) id: String,
    pub(crate) timed_out: bool,
    pub(crate) job: NonZeroU64,
}

/// What came of an [`UnrelatedRerun`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    /// GitHub didn't re-run the jobs.
    NotStarted,
    Passed,
    Failed,
}

impl UnrelatedRerun {
    /// The re-run the step's comment `body` saves, in its last line.
    pub(crate) fn from_comment(body: &str) -> Option<Self> {
        let encoded = body
            .lines()
            .last()?
            .strip_prefix(UNRELATED_MARKER)?
            .strip_suffix(" -->")?;
        let bytes = BASE64URL_NOPAD.decode(encoded.as_bytes()).ok()?;
        let saved: Self = serde_json::from_slice(&bytes).ok()?;
        let hex = |text: &str| text.bytes().all(|b| b.is_ascii_hexdigit());
        let commit = matches!(saved.head.len(), 40 | 64) && hex(&saved.head);
        let jobs = !saved.jobs.is_empty()
            && saved.jobs.iter().all(|job| {
                !job.check.trim().is_empty()
                    && !job.check.contains(|c: char| c.is_control() || c == '`')
                    && job.name_hash.len() == 64
                    && hex(&job.name_hash)
            });
        let tests = !saved.tests.is_empty()
            && saved.tests.iter().all(|test| {
                crate::fix_main::test_id(&test.id) && saved.jobs.iter().any(|j| j.job == test.job)
            });
        (commit && jobs && tests).then_some(saved)
    }

    /// The step's comment on the pull request, of repository `slug` on `host`: what it re-ran
    /// and what came of it, which it saves in its last line.
    pub(crate) fn comment(&self, host: &str, slug: &str) -> String {
        let head = self.head.get(..7).unwrap_or(&self.head);
        let names: Vec<String> = self.jobs.iter().map(|j| format!("`{}`", j.check)).collect();
        let names = names.join(", ");
        let unrelated = "only on tests that look unrelated to this pull request's change and \
                         that main passes";
        let text = match self.outcome {
            None => format!(
                "Re-running {names} once on `{head}`: it failed {unrelated}. This uses no CI fix."
            ),
            Some(Outcome::Passed) => format!(
                "Flaky tests on `{head}`: each failed, then passed when its job ran again on the \
                 same commit. This used no CI fix."
            ),
            Some(Outcome::Failed) => format!(
                "Re-ran {names} once on `{head}`: it had failed {unrelated}. It failed again, so \
                 a CI fix looks at the logs of both runs."
            ),
            Some(Outcome::NotStarted) => format!(
                "{names} failed on `{head}` {unrelated}, but GitHub didn't re-run it, so a CI \
                 fix looks at it."
            ),
        };
        let tests: Vec<String> = self
            .tests
            .iter()
            .map(|test| self.line(test, host, slug))
            .collect();
        let json = serde_json::to_vec(self).expect("a re-run serializes");
        format!(
            "{text}\n\n{}\n\n{UNRELATED_MARKER}{} -->",
            tests.join("\n"),
            BASE64URL_NOPAD.encode(&json)
        )
    }

    /// The comment's line of `test`, with a link to each of its runs.
    fn line(&self, test: &UnrelatedFailure, host: &str, slug: &str) -> String {
        let how = if test.timed_out {
            "timed out"
        } else {
            "failed"
        };
        let mut line = format!("- `{}` {how}", test.id);
        if let Some(job) = self.jobs.iter().find(|j| j.job == test.job) {
            line = format!(
                "{line} in [`{}`]({})",
                job.check,
                job.url(host, slug, job.job)
            );
            if let Some(again) = job.again {
                let passed = job.url(host, slug, again);
                line = format!("{line} and passed in [its re-run]({passed})");
            }
        }
        line
    }

    /// What the step's card and the feed say of each job that passed when it ran again: both
    /// runs before the tests, since a long line is cut.
    pub(crate) fn flaky_notes(&self, host: &str, slug: &str) -> Vec<String> {
        let mut notes = Vec::new();
        for job in &self.jobs {
            let Some(again) = job.again else { continue };
            let tests: Vec<_> = self.tests.iter().filter(|t| t.job == job.job).collect();
            if tests.is_empty() {
                continue;
            }
            let mut names: Vec<String> = tests
                .iter()
                .take(NOTED_TESTS)
                .map(|test| {
                    let how = if test.timed_out { " (timed out)" } else { "" };
                    format!("`{}`{how}", test.id)
                })
                .collect();
            if tests.len() > NOTED_TESTS {
                names.push(format!("{} more", tests.len() - NOTED_TESTS));
            }
            notes.push(format!(
                "`{}` passed when it ran again, so no CI fix was used (failed run {} and passing \
                 run {} of the same commit); flaky: {}",
                job.check,
                job.url(host, slug, job.job),
                job.url(host, slug, again),
                names.join(", ")
            ));
        }
        notes
    }
}

impl UnrelatedJob {
    fn url(&self, host: &str, slug: &str, job: NonZeroU64) -> String {
        format!("https://{host}/{slug}/actions/runs/{}/job/{job}", self.run)
    }
}

/// Why a cancelled check waits for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NeedsPerson {
    /// A run of its job was cancelled after the step re-ran it: its re-run, or another.
    CancelledAgain,
    /// GitHub refused to re-run its job, saying why.
    Refused(String),
    /// It isn't a GitHub Actions job, which the step re-runs.
    NotActions,
}

impl NeedsPerson {
    /// Whether a person's Retry re-runs its job.
    pub(crate) fn retry(&self) -> bool {
        !matches!(self, Self::NotActions)
    }
}

/// What a pull request step does next about a cancelled check (see [`CancelledReruns::next`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Next {
    /// It re-runs job `job` of workflow run `run`: with `after_run`, once that run finished.
    Rerun {
        run: NonZeroU64,
        job: NonZeroU64,
        after_run: bool,
    },
    /// It re-ran its job, and waits for GitHub to report the re-run.
    Reran,
    /// It waits for a person.
    Person(NeedsPerson),
    /// It waits until it can tell which job it is, and whether it re-ran it before.
    Wait,
}

/// A re-run a step asks GitHub for at its next look, though it re-ran the check's job or GitHub
/// refused it before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    /// A person's Retry asked for it, and a failure that passes stopped it.
    Asked,
    /// GitHub re-runs the job only once its workflow run has finished.
    AfterRun,
}

/// What a step did of a cancelled check on a head.
#[derive(Debug, Default)]
struct Rerun {
    /// The job of the cancelled check run it re-ran last.
    reran: Option<NonZeroU64>,
    /// The job whose re-run it asks for at its next look.
    pending: Option<(NonZeroU64, Pending)>,
    /// The job GitHub refused to re-run, and why.
    refused: Option<(NonZeroU64, String)>,
}

/// What a pull request step keeps a cancelled check's re-runs by, with its head: the job of a
/// workflow file it runs, so that two check runs of one job share them and jobs of the same name
/// in different workflows don't; its name when the step can't tell its job.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Runs {
    Job(Job),
    Named(String),
}

impl Runs {
    /// What check `name`, which runs `job` when the step can tell, is kept by.
    fn of(name: &str, job: Option<&Job>) -> Self {
        job.map_or_else(
            || Self::Named(name.to_owned()),
            |job| Self::Job(job.clone()),
        )
    }
}

/// What a pull request step did of the cancelled checks on its heads, by head and job (see
/// [`Runs`]).
#[derive(Debug, Default)]
pub(crate) struct CancelledReruns(HashMap<(String, Runs), Rerun>);

impl CancelledReruns {
    fn key(check: &CancelledCheck) -> (String, Runs) {
        let runs = Runs::of(&check.name, check.workflow_job.as_ref());
        (check.head.clone(), runs)
    }

    fn of(&mut self, check: &CancelledCheck) -> &mut Rerun {
        self.0.entry(Self::key(check)).or_default()
    }

    /// What the step does next about `check`. It re-runs its job once on its own, once it
    /// `loaded` its earlier comments on the pull request, which say whether it re-ran it before.
    /// While it waits for a person, a person's Retry (`asked`) re-runs it again.
    pub(crate) fn next(&self, check: &CancelledCheck, asked: bool, loaded: bool) -> Next {
        let Some((run, job)) = check.job else {
            return if check.actions {
                Next::Wait
            } else {
                Next::Person(NeedsPerson::NotActions)
            };
        };
        let rerun = |after_run| Next::Rerun {
            run,
            job,
            after_run,
        };
        let Some(done) = self.0.get(&Self::key(check)) else {
            return if asked || loaded {
                rerun(false)
            } else {
                Next::Wait
            };
        };
        if done.reran == Some(job) {
            return Next::Reran;
        }
        match done.pending {
            Some((pending, Pending::AfterRun)) if pending == job => return rerun(!asked),
            Some((pending, Pending::Asked)) if pending == job => return rerun(false),
            _ => {}
        }
        if asked {
            return rerun(false);
        }
        if done.reran.is_some() {
            return Next::Person(NeedsPerson::CancelledAgain);
        }
        match &done.refused {
            Some((refused, why)) if *refused == job => {
                Next::Person(NeedsPerson::Refused(why.clone()))
            }
            _ if loaded => rerun(false),
            _ => Next::Wait,
        }
    }

    /// GitHub took the re-run of `check`'s job `job`.
    pub(crate) fn reran(&mut self, check: &CancelledCheck, job: NonZeroU64) {
        *self.of(check) = Rerun {
            reran: Some(job),
            ..Rerun::default()
        };
    }

    /// GitHub re-runs `check`'s job `job` only once its workflow run has finished: the step
    /// asks again then.
    pub(crate) fn after_run(&mut self, check: &CancelledCheck, job: NonZeroU64) {
        self.of(check).pending = Some((job, Pending::AfterRun));
    }

    /// A failure that passes stopped the re-run of `check`'s job `job` a person asked for: the
    /// step asks again at its next look.
    pub(crate) fn keep_asked(&mut self, check: &CancelledCheck, job: NonZeroU64) {
        let rerun = self.of(check);
        if rerun.pending.is_none_or(|(pending, _)| pending != job) {
            rerun.pending = Some((job, Pending::Asked));
        }
    }

    /// GitHub refused to re-run `check`'s job `job`, saying `why`.
    pub(crate) fn refused(&mut self, check: &CancelledCheck, job: NonZeroU64, why: String) {
        let rerun = self.of(check);
        rerun.refused = Some((job, why));
        rerun.pending = None;
    }

    /// Takes in the re-runs the step saved on the pull request (`saved`, oldest first), as
    /// after a restart: the last of each head's job, unless the step re-ran one since.
    pub(crate) fn restore(&mut self, saved: &[Saved]) {
        let mut last = HashMap::new();
        for saved in saved {
            let runs = Runs::of(&saved.check, saved.workflow_job.as_ref());
            last.insert((saved.head.clone(), runs), saved.job);
        }
        for (key, job) in last {
            self.0.entry(key).or_default().reran.get_or_insert(job);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "d38eed2f0c1b2a3948576a6b5c4d3e2f1a0b9c8d";

    fn id(n: u64) -> NonZeroU64 {
        NonZeroU64::new(n).unwrap()
    }

    /// windows.yml's `test-windows` job.
    fn windows_job() -> Job {
        Job {
            workflow: ".github/workflows/windows.yml".to_owned(),
            name: "test-windows".to_owned(),
        }
    }

    /// ci.yml's `windows / test-windows`, a run of [`windows_job`], cancelled on [`HEAD`] in
    /// job `job` of run 41.
    fn cancelled(job: u64) -> CancelledCheck {
        CancelledCheck {
            name: "windows / test-windows".to_owned(),
            head: HEAD.to_owned(),
            actions: true,
            job: Some((id(41), id(job))),
            workflow_job: Some(windows_job()),
        }
    }

    fn rerun(job: u64, after_run: bool) -> Next {
        Next::Rerun {
            run: id(41),
            job: id(job),
            after_run,
        }
    }

    /// Issue #1717: a cancelled check run that no other run of its job replaced has its job
    /// re-run once, once its step read its earlier comments, and once its workflow run finished
    /// when GitHub refused for that. While GitHub still reports the run it re-ran, it waits,
    /// whatever a person asks. Once the re-run was cancelled too, it waits for a person, whose
    /// Retry re-runs it again, at the next look if a failure that passes stopped it. Its card
    /// says which at each stage.
    #[test]
    fn a_cancelled_checks_job_is_re_run_once_then_waits_for_a_person_whose_retry_re_runs_it() {
        let mut reruns = CancelledReruns::default();
        let check = cancelled(902);
        assert_eq!(reruns.next(&check, false, false), Next::Wait);
        assert_eq!(
            check.wait(),
            "`windows / test-windows` to run again: it was cancelled on `d38eed2` and no other \
             run replaced it"
        );
        assert_eq!(reruns.next(&check, false, true), rerun(902, false));
        reruns.after_run(&check, id(902));
        assert_eq!(reruns.next(&check, false, true), rerun(902, true));
        assert_eq!(
            check.after_run(),
            "`windows / test-windows` was cancelled on `d38eed2` and no other run replaced it: \
             re-running it once its workflow run finishes"
        );
        reruns.reran(&check, id(902));
        for asked in [false, true] {
            assert_eq!(reruns.next(&check, asked, true), Next::Reran);
        }
        assert_eq!(
            check.reran(),
            "re-ran `windows / test-windows`, cancelled on `d38eed2`: waiting for it"
        );

        let again = cancelled(903);
        let person = Next::Person(NeedsPerson::CancelledAgain);
        assert_eq!(reruns.next(&again, false, true), person);
        assert!(NeedsPerson::CancelledAgain.retry());
        assert_eq!(
            again.needs_person(&NeedsPerson::CancelledAgain),
            "`windows / test-windows` was cancelled on `d38eed2` and no other run replaced it: \
             re-run it, or press Try another round"
        );
        assert_eq!(reruns.next(&again, true, true), rerun(903, false));
        reruns.keep_asked(&again, id(903));
        assert_eq!(reruns.next(&again, false, true), rerun(903, false));
        reruns.reran(&again, id(903));
        assert_eq!(reruns.next(&again, false, true), Next::Reran);

        // The same check on another head is another: its job is re-run on its own.
        let other = CancelledCheck {
            head: "a".repeat(40),
            ..cancelled(950)
        };
        assert_eq!(reruns.next(&other, false, true), rerun(950, false));
    }

    /// Issue #1717: when GitHub refused to re-run a cancelled check's job, it waits for a
    /// person, saying what GitHub said, and the step asks no more until a person's Retry. A
    /// later run of its job that was cancelled too is re-run on its own: the step re-ran none.
    /// A check of another app than GitHub Actions waits for a person without Retry, and one
    /// whose job it can't tell yet waits.
    #[test]
    fn a_cancelled_check_github_refused_to_re_run_or_of_another_app_waits_for_a_person() {
        let mut reruns = CancelledReruns::default();
        let check = cancelled(902);
        let why = "Resource not accessible by integration (HTTP 403)".to_owned();
        reruns.refused(&check, id(902), why.clone());
        let refused = NeedsPerson::Refused(why);
        assert_eq!(
            reruns.next(&check, false, true),
            Next::Person(refused.clone())
        );
        assert!(refused.retry());
        assert_eq!(
            check.needs_person(&refused),
            "`windows / test-windows` was cancelled on `d38eed2` and no other run replaced it: \
             GitHub refused to re-run it (Resource not accessible by integration (HTTP 403)); \
             re-run it, or press Try another round"
        );
        assert_eq!(reruns.next(&check, true, true), rerun(902, false));
        assert_eq!(reruns.next(&cancelled(904), false, true), rerun(904, false));

        let other = CancelledCheck {
            name: "build".to_owned(),
            actions: false,
            job: None,
            workflow_job: None,
            ..cancelled(902)
        };
        let not_actions = Next::Person(NeedsPerson::NotActions);
        assert_eq!(reruns.next(&other, true, true), not_actions);
        assert!(!NeedsPerson::NotActions.retry());
        assert_eq!(
            other.needs_person(&NeedsPerson::NotActions),
            "`build` was cancelled on `d38eed2` and no other run replaced it: re-run it; the \
             step re-runs only GitHub Actions jobs"
        );
        let unread = CancelledCheck {
            job: None,
            workflow_job: None,
            ..cancelled(902)
        };
        assert_eq!(reruns.next(&unread, true, true), Next::Wait);
    }

    /// Issue #1717: the step's comment saves the re-run in its last line, with the job it ran,
    /// and the step reads it back after a restart: it doesn't re-run that job again, and a later
    /// cancelled run of it waits for a person. The last saved re-run of a check counts, unless
    /// the step re-ran one since. A line that isn't the comment's last, or that names no commit,
    /// saves nothing.
    #[test]
    fn a_re_run_saved_on_the_pull_request_isnt_re_run_again_after_a_restart() {
        let check = cancelled(902);
        let body = Saved::of(&check, id(902)).comment(&check);
        assert!(
            body.starts_with(
                "Re-ran `windows / test-windows`: it was cancelled on `d38eed2` and no other \
                 run replaced it.\n\n<!-- proofkin-cancelled-rerun: "
            ),
            "{body}"
        );
        let saved = Saved::from_comment(&body).unwrap();
        assert_eq!(saved, Saved::of(&check, id(902)));
        let json = serde_json::json!({
            "head": HEAD, "check": "windows / test-windows", "job": 902,
            "workflow_job": {"workflow": ".github/workflows/windows.yml", "name": "test-windows"},
        });
        assert_eq!(serde_json::to_value(&saved).unwrap(), json);
        assert_eq!(Saved::from_comment(&format!("{body}\nmore")), None);
        let elsewhere = CancelledCheck {
            head: "main".to_owned(),
            ..check.clone()
        };
        let body = Saved::of(&elsewhere, id(902)).comment(&elsewhere);
        assert_eq!(Saved::from_comment(&body), None);

        let mut restarted = CancelledReruns::default();
        restarted.restore(&[Saved::of(&check, id(901)), saved.clone()]);
        assert_eq!(restarted.next(&check, false, true), Next::Reran);
        assert_eq!(
            restarted.next(&cancelled(903), false, true),
            Next::Person(NeedsPerson::CancelledAgain)
        );

        let mut kept = CancelledReruns::default();
        kept.reran(&check, id(905));
        kept.restore(&[saved]);
        assert_eq!(kept.next(&cancelled(905), false, true), Next::Reran);
    }

    /// Issue #1717: the step re-runs each job once per head on its own, whichever of its check
    /// runs was cancelled, before a restart as after one. Once it re-ran ci.yml's call of
    /// windows.yml (`windows / test-windows`), a cancelled run of windows.yml's own
    /// `test-windows`, the same job, waits for a person. docs.yml's `test-windows` is another
    /// job, which it re-runs on its own. A check whose job it can't tell is kept by its name.
    #[test]
    fn a_step_re_runs_each_job_once_per_head_whichever_of_its_check_runs_was_cancelled() {
        let caller = cancelled(902);
        let direct = CancelledCheck {
            name: "test-windows".to_owned(),
            job: Some((id(51), id(950))),
            ..cancelled(902)
        };
        let docs = CancelledCheck {
            job: Some((id(52), id(960))),
            workflow_job: Some(Job {
                workflow: ".github/workflows/docs.yml".to_owned(),
                name: "test-windows".to_owned(),
            }),
            ..direct.clone()
        };
        let rerun = |run, job| Next::Rerun {
            run: id(run),
            job: id(job),
            after_run: false,
        };
        let mut reruns = CancelledReruns::default();
        reruns.reran(&caller, id(902));
        let body = Saved::of(&caller, id(902)).comment(&caller);
        let mut restarted = CancelledReruns::default();
        restarted.restore(&[Saved::from_comment(&body).unwrap()]);
        for reruns in [&reruns, &restarted] {
            let person = Next::Person(NeedsPerson::CancelledAgain);
            assert_eq!(reruns.next(&direct, false, true), person);
            assert_eq!(reruns.next(&docs, false, true), rerun(52, 960));
        }
        let unknown = CancelledCheck {
            workflow_job: None,
            ..direct
        };
        assert_eq!(reruns.next(&unknown, false, true), rerun(51, 950));
    }

    /// Issue #4664: the comment of a head's re-run of failures that look unrelated names each
    /// test with its failed and its passing run once it passed, and saves the re-run in its last
    /// line, which a restarted step reads back. A record whose head isn't a commit, whose test
    /// isn't a test id, or whose job's name would leave its code span saves nothing.
    #[test]
    fn an_unrelated_re_runs_comment_names_the_flaky_tests_and_saves_the_re_run() {
        let mut rerun = UnrelatedRerun {
            head: HEAD.to_owned(),
            jobs: vec![UnrelatedJob {
                check: "test".to_owned(),
                name_hash: "b".repeat(64),
                run: id(42),
                job: id(713),
                attempt: 1,
                again: None,
            }],
            tests: vec![UnrelatedFailure {
                id: "ui::page_loads".to_owned(),
                timed_out: true,
                job: id(713),
            }],
            outcome: None,
        };
        let failed = "https://github.com/acme/app/actions/runs/42/job/713";
        let passed = "https://github.com/acme/app/actions/runs/42/job/714";
        let comment = |rerun: &UnrelatedRerun| rerun.comment("github.com", "acme/app");
        let body = comment(&rerun);
        let line = format!("- `ui::page_loads` timed out in [`test`]({failed})\n");
        assert!(body.contains(&line), "{body}");
        assert_eq!(UnrelatedRerun::from_comment(&body), Some(rerun.clone()));
        assert_eq!(UnrelatedRerun::from_comment(&format!("{body}\nmore")), None);

        rerun.outcome = Some(Outcome::Passed);
        rerun.jobs[0].again = Some(id(714));
        let body = comment(&rerun);
        assert!(body.starts_with("Flaky tests on `d38eed2`"), "{body}");
        let both = format!("({failed}) and passed in [its re-run]({passed})");
        assert!(body.contains(&both), "{body}");
        assert_eq!(UnrelatedRerun::from_comment(&body), Some(rerun.clone()));
        let notes = rerun.flaky_notes("github.com", "acme/app");
        assert_eq!(notes.len(), 1);
        for part in ["`ui::page_loads` (timed out)", failed, passed] {
            assert!(notes[0].contains(part), "{notes:?}");
        }

        let refused = |change: &dyn Fn(&mut UnrelatedRerun)| {
            let mut changed = rerun.clone();
            change(&mut changed);
            assert_eq!(UnrelatedRerun::from_comment(&comment(&changed)), None);
        };
        refused(&|rerun| "main".clone_into(&mut rerun.head));
        refused(&|rerun| "a` @team".clone_into(&mut rerun.tests[0].id));
        refused(&|rerun| rerun.tests[0].job = id(9));
        refused(&|rerun| "a` @team".clone_into(&mut rerun.jobs[0].check));
        refused(&|rerun| rerun.jobs.clear());
    }
}
