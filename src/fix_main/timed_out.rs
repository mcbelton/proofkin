//! A step that timed out (#4336), as a Windows test part does at its step's time limit on a slow
//! runner. Its job ends failed, not cancelled, so report-failure names the step on a line of the
//! issue's text ([`steps`]): "Tests (part 1 of 5) timed out after 50 minutes, at test 1,694 of
//! 2,069". Fix main first then does as for a job GitHub cancelled at its time limit (#3120): it
//! re-runs the run's failed jobs once, and a pass closes the issue as GitHub's or a slow
//! runner's failure. That holds only while nothing else failed: the text names no failing test,
//! the line of a step that runs tests says how far they got or that none had started, which shows
//! that its output was read for failed ones ([`TimedOut::may_hide_a_failure`]), and the text says
//! no other job failed or GitHub's list of the attempt's jobs shows it ([`explain`]).

use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::github::{AttemptJob, FailedStep, Github};
use super::{Cancelled, Taken};
use crate::llm::thousands;

/// The most timed-out steps read from an issue's text.
const MAX_STEPS: usize = 20;

/// The jobs that make another fail with them, besides the parts of a matrix job (see
/// [`sums_up`]), as this repository's ci.yml and windows.yml name them: each with the job that
/// sums it up.
const SUMMED: [(&str, &str); 4] = [
    ("fmt-clippy", "test"),
    ("fmt-clippy", "test-windows"),
    ("test-build", "test"),
    ("test-windows-build", "test-windows"),
];

/// The steps at which a job that sums up others fails because one of them didn't pass, as this
/// repository's workflows name them. At another step, as its checkout or a download, it failed by
/// itself.
const SUM_STEPS: [&str; 3] = [
    "Evidence (gates, tests, claims)",
    "The jobs it needs",
    "The shards",
];

/// The steps that run after another failed and then fail for want of the files it didn't leave,
/// as this repository's workflows name them. Any other step that runs then, as `clippy` after
/// `fmt`, fails by itself.
const FOLLOWING_STEPS: [&str; 3] = [
    "Keep the part's log with its JUnit file",
    "Upload the part's results",
    "Evidence summary",
];

/// The step of whole-page.yml that runs tests, and goes on after one fails.
const WHOLE_PAGE_TESTS: &str = "Whole-page tests at 00:30 and 12:00 UTC";

/// The whole line that names a step that timed out: its name, plain words only as they go into
/// comments and a plan's goal (in backticks, so an `@` mentions nobody), its limit, then how far
/// its tests got, when that is known. A step without a name of its own is "Run
/// actions/checkout@v7".
static LINE: LazyLock<Regex> = LazyLock::new(|| {
    let number = r"[1-9][0-9]{0,2}(?:,[0-9]{3})*";
    Regex::new(&format!(
        r"^(?<step>[A-Za-z0-9][A-Za-z0-9 _./(),:+'@?-]{{0,99}}) timed out after (?<minutes>{number}) minutes?(?:, at test (?<done>0|{number}) of (?<total>{number})|(?<unstarted>, before any test started))?$"
    ))
    .expect("a valid regex")
});

/// A step report-failure said timed out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimedOut {
    /// Its name, as the workflow and GitHub's list of jobs give it.
    pub step: String,
    pub minutes: u64,
    /// The test it was at, of how many: none when its line doesn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<(u64, u64)>,
    /// Its line says that it ended before any test started, so none failed in it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unstarted: bool,
}

impl TimedOut {
    fn of(line: &str) -> Option<Self> {
        let found = LINE.captures(line.trim())?;
        let number = |name: &str| -> Option<u64> {
            found.name(name)?.as_str().replace(',', "").parse().ok()
        };
        let at = match found.name("total") {
            Some(_) => {
                let (done, total) = (number("done")?, number("total")?);
                if done > total {
                    return None;
                }
                Some((done, total))
            }
            None => None,
        };
        Some(Self {
            step: found["step"].to_owned(),
            minutes: number("minutes")?,
            at,
            unstarted: found.name("unstarted").is_some(),
        })
    }

    /// Whether a test may have failed in it that the issue doesn't list: it runs tests, as this
    /// repository's workflows name such steps, and its line says neither how far they got nor that
    /// none had started. report-failure writes either only once it read the step's output, whose
    /// failed tests it lists.
    fn may_hide_a_failure(&self) -> bool {
        self.at.is_none()
            && !self.unstarted
            && (self.step.starts_with("Tests (part ") || self.step == WHOLE_PAGE_TESTS)
    }

    /// "step `Tests (part 1 of 5)` timed out after 50 minutes, at test 1,694 of 2,069".
    fn words(&self) -> String {
        let at = self
            .at
            .map(|(done, total)| format!(", at test {} of {}", thousands(done), thousands(total)))
            .or_else(|| {
                self.unstarted
                    .then(|| ", before any test started".to_owned())
            })
            .unwrap_or_default();
        format!(
            "step `{}` timed out after {} minute{}{at}",
            self.step,
            thousands(self.minutes),
            if self.minutes == 1 { "" } else { "s" }
        )
    }
}

/// The steps an issue's text says timed out, each on a line of its own that says nothing else.
pub(super) fn steps(body: &str) -> Vec<TimedOut> {
    body.lines()
        .filter_map(TimedOut::of)
        .take(MAX_STEPS)
        .collect()
}

/// The steps that timed out, in words (see [`TimedOut::words`]).
pub(super) fn words(steps: &[TimedOut]) -> String {
    steps
        .iter()
        .map(TimedOut::words)
        .collect::<Vec<_>>()
        .join(", and ")
}

/// Whether failed step `step` has the name of one of `steps`. Jobs may share a step's name, so
/// only GitHub's annotation on its job tells that it timed out there ([`FailedStep::timed_out`]).
fn named(step: &FailedStep, steps: &[TimedOut]) -> bool {
    steps.iter().any(|s| s.step == step.name)
}

/// Whether every failed job of `jobs`, those of attempt `attempt`, failed only because of `steps`
/// that timed out. Each step that failed in it is one of them and timed out in that job, or is one
/// of [`SUM_STEPS`] in the job that sums up such a job, or one GitHub cancelled at its time limit
/// (`cancelled`), and fails with it (see [`sums_up`]), or comes after such a step and fails with it
/// ([`FOLLOWING_STEPS`]). A job in which any other step failed, or none did, really failed.
fn explain(jobs: &[AttemptJob], steps: &[TimedOut], cancelled: &[Cancelled], attempt: u32) -> bool {
    let failed: Vec<&AttemptJob> = jobs.iter().filter(|j| j.job.failed()).collect();
    let timed_out = |step: &FailedStep| step.timed_out && named(step, steps);
    let mut ended: Vec<&str> = failed
        .iter()
        .filter(|job| job.failed_steps.iter().any(timed_out))
        .map(|job| job.job.name.as_str())
        .collect();
    if ended.is_empty() {
        return false;
    }
    ended.extend(
        cancelled
            .iter()
            .filter(|c| c.of_attempt(attempt))
            .map(|c| c.job.as_str()),
    );
    failed.iter().all(|job| {
        let sums = ended.iter().any(|name| sums_up(&job.job.name, name));
        !job.failed_steps.is_empty()
            && job.failed_steps.iter().enumerate().all(|(at, step)| {
                let name = step.name.as_str();
                timed_out(step)
                    || (sums && SUM_STEPS.contains(&name))
                    || (at > 0 && FOLLOWING_STEPS.contains(&name))
            })
    })
}

/// Whether job `sum` fails because job `name`, which it needs, didn't pass: it sums up the matrix
/// job `name` is a part of, or is its job in [`SUMMED`]. Both are of one workflow: a called one's
/// jobs are named `<calling job> / <its job>`.
fn sums_up(sum: &str, name: &str) -> bool {
    fn split(name: &str) -> (&str, &str) {
        name.rsplit_once(" / ").unwrap_or(("", name))
    }
    let ((sum_caller, sum), (caller, job)) = (split(sum), split(name));
    sum_caller == caller && (SUMMED.contains(&(job, sum)) || matrix_sum(job) == Some(sum))
}

/// The job that sums up the parts of which matrix job `part` is one, as this repository's
/// workflows name them: `test` for `test (part 1)`, and `ux` for `ux-shard (1)`.
fn matrix_sum(part: &str) -> Option<&str> {
    let (job, _) = part.strip_suffix(')')?.rsplit_once(" (")?;
    Some(job.strip_suffix("-shard").unwrap_or(job))
}

impl Taken {
    /// Whether only GitHub's list of its run's jobs can say that nothing failed but the steps
    /// its text names as timed out: the text names no failing test, none of those steps may hide
    /// one, and it doesn't say that no other job failed.
    pub(super) fn asks_jobs(&self) -> bool {
        !self.timed_out.is_empty()
            && !self.only_cancelled
            && self.names_no_test()
            && !self.timed_out.iter().any(TimedOut::may_hide_a_failure)
    }

    /// What failed for GitHub's or a slow runner's reasons, in words that go on a sentence:
    /// "GitHub cancelled `test` (GitHub kept no log) after running past its time limit".
    pub(super) fn githubs_words(&self) -> String {
        let cancelled = (!self.cancelled.is_empty()).then(|| {
            format!(
                "GitHub cancelled {} after running past its time limit",
                super::cancelled_words(&self.cancelled)
            )
        });
        let steps = (!self.timed_out.is_empty()).then(|| words(&self.timed_out));
        cancelled
            .into_iter()
            .chain(steps)
            .collect::<Vec<_>>()
            .join(", and ")
    }

    /// Whose failure it is when its re-run passes. A step's time limit is the workflow's own, so
    /// a slow runner may be why it ran out.
    pub(super) fn whose(&self) -> &'static str {
        if self.timed_out.is_empty() {
            "GitHub's failure"
        } else {
            "GitHub's or a slow runner's failure"
        }
    }
}

impl Github {
    /// Whether nothing failed in attempt `attempt` of run `run` of `repo` but the steps `taken`'s
    /// text names as timed out, by GitHub's list of the attempt's jobs and its annotations on
    /// those that failed at such a step (see [`explain`]). False when GitHub has no such list.
    pub(super) async fn only_timed_out(
        &self,
        repo: &str,
        run: u64,
        attempt: u32,
        taken: &Taken,
    ) -> Result<bool> {
        let Some(mut jobs) = self.attempt_jobs(repo, run, attempt).await? else {
            return Ok(false);
        };
        for job in &mut jobs {
            let at_one = |step: &FailedStep| named(step, &taken.timed_out);
            if job.job.failed() && job.failed_steps.iter().any(at_one) {
                self.mark_timed_out(repo, job).await?;
            }
        }
        Ok(explain(&jobs, &taken.timed_out, &taken.cancelled, attempt))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Issue #4336: a step that timed out is read only from a line that is exactly its name, its
    /// limit and, when known, the test it was at, with thousands separators, or that none had
    /// started; it is said back in the same words. Prose, a line with more in it and a malformed
    /// count name none.
    #[test]
    fn only_a_line_of_its_own_names_a_step_that_timed_out() {
        let line = "Tests (part 1 of 5) timed out after 50 minutes, at test 1,694 of 2,069";
        let body = format!(
            "Windows CI failed: [run](https://github.com/acme/app/actions/runs/100).\r\n\r\n\
             {line}\r\nEvidence (gates, tests, claims) timed out after 1 minute\r\n\
             Tests (part 2 of 5) timed out after 50 minutes, before any test started\r\n"
        );
        let found = steps(&body);
        assert_eq!(
            found,
            [
                TimedOut {
                    step: "Tests (part 1 of 5)".into(),
                    minutes: 50,
                    at: Some((1_694, 2_069)),
                    unstarted: false,
                },
                TimedOut {
                    step: "Evidence (gates, tests, claims)".into(),
                    minutes: 1,
                    at: None,
                    unstarted: false,
                },
                TimedOut {
                    step: "Tests (part 2 of 5)".into(),
                    minutes: 50,
                    at: None,
                    unstarted: true,
                },
            ]
        );
        assert_eq!(
            words(&found),
            "step `Tests (part 1 of 5)` timed out after 50 minutes, at test 1,694 of 2,069, and \
             step `Evidence (gates, tests, claims)` timed out after 1 minute, and \
             step `Tests (part 2 of 5)` timed out after 50 minutes, before any test started"
        );
        for other in [
            "Tests timed out",
            "Tests timed out after 50 seconds",
            "Tests timed out after 50 minutes, as it did yesterday",
            "Tests timed out after 50 minutes, at test 1694 of 2069",
            "Tests timed out after 50 minutes, at test 16,94 of 2,069",
            "Tests timed out after 50 minutes, at test 2,070 of 2,069",
            "Tests timed out after 50 minutes, at test 99,999,999,999,999,999,999 of 2,069",
            "Tests timed out after 50 minutes, at test 1 of 2, before any test started",
            "Tests timed out after 0 minutes",
            "- Tests timed out after 50 minutes",
            "> Tests timed out after 50 minutes",
            "`Tests` timed out after 50 minutes",
            "[Tests](https://example.com) timed out after 50 minutes",
            " timed out after 50 minutes",
        ] {
            assert_eq!(steps(other), [], "{other}");
        }
    }

    /// Issue #4336: every step with a time limit in the four workflows that open an issue about
    /// main failing is read from the line `scripts/evidence.py --what-failed` writes for it,
    /// whatever its name has: an apostrophe, a question mark, or the `@` of an action without a
    /// name. Without a count, only the steps that run tests may hide a failed one.
    #[test]
    fn every_step_with_a_time_limit_in_the_workflows_is_read_from_its_line() {
        let mut names = Vec::new();
        for file in ["ci.yml", "windows.yml", "ux.yml", "whole-page.yml"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(".github/workflows")
                .join(file);
            let mut name = String::new();
            for line in std::fs::read_to_string(path).unwrap().lines() {
                let key = line.strip_prefix("      - ");
                if key.is_some() {
                    name.clear();
                }
                let Some(key) = key.or_else(|| line.strip_prefix("        ")) else {
                    continue;
                };
                if let Some(given) = key.strip_prefix("name: ") {
                    name = given.replace("${{ matrix.part }}", "1");
                } else if let Some(action) = key.strip_prefix("uses: ")
                    && name.is_empty()
                {
                    name = format!("Run {action}");
                } else if let Some(minutes) = key.strip_prefix("timeout-minutes: ") {
                    assert!(!name.is_empty(), "{file}: a step to name: {line}");
                    let expected = TimedOut {
                        step: name.clone(),
                        minutes: minutes.parse().unwrap(),
                        at: None,
                        unstarted: false,
                    };
                    let line = format!("{name} timed out after {minutes} minutes");
                    assert_eq!(steps(&line), [expected], "{file}");
                    names.push(name.clone());
                }
            }
        }
        for name in [
            "Tests (part 1 of 3)",
            "Tests (part 1 of 5)",
            "Upload the part's results",
            "Run actions/checkout@v7",
            "Whole-page tests at 00:30 and 12:00 UTC",
        ] {
            assert!(names.iter().any(|n| n == name), "{name}: {names:?}");
        }
        names.retain(|name| {
            steps(&format!("{name} timed out after 50 minutes"))[0].may_hide_a_failure()
        });
        assert_eq!(
            names,
            [
                "Tests (part 1 of 3)",
                "Tests (part 1 of 5)",
                WHOLE_PAGE_TESTS
            ]
        );
    }

    fn job(name: &str, conclusion: &str, steps: &[(&str, &str)]) -> AttemptJob {
        let steps: Vec<Value> = steps
            .iter()
            .map(|(name, conclusion)| json!({ "name": name, "conclusion": conclusion }))
            .collect();
        AttemptJob::of(&json!({
            "id": 1, "name": name, "conclusion": conclusion, "steps": steps,
        }))
        .unwrap()
    }

    /// `job`, whose first failed step GitHub's annotation says timed out.
    fn stopped(mut job: AttemptJob) -> AttemptJob {
        job.failed_steps[0].timed_out = true;
        job
    }

    /// Issue #4336: a step that runs though an earlier one timed out, as `clippy` after `fmt`,
    /// and failed is a failure of its own unless it timed out too. One that only lacks the files
    /// the timed-out step didn't leave isn't, but fails by itself when it is the first to fail.
    #[test]
    fn each_failed_step_of_a_job_needs_a_timeout_that_explains_it() {
        let gates = || {
            let steps = [("fmt", "failure"), ("clippy", "failure")];
            stopped(job("fmt-clippy", "failure", &steps))
        };
        let both = steps("fmt timed out after 2 minutes\nclippy timed out after 50 minutes");
        assert!(!explain(&[gates()], &both[..1], &[], 1));
        assert!(
            !explain(&[gates()], &both, &[], 1),
            "clippy didn't time out"
        );
        let mut slow = gates();
        slow.failed_steps[1].timed_out = true;
        assert!(explain(&[slow], &both, &[], 1));

        let named = steps("Install Linux test dependencies timed out after 6 minutes");
        let kept = [
            ("Install Linux test dependencies", "failure"),
            ("Keep the part's log with its JUnit file", "failure"),
            ("Upload the part's results", "failure"),
        ];
        let part = stopped(job("test (part 1)", "failure", &kept));
        assert!(explain(std::slice::from_ref(&part), &named, &[], 1));
        let other = job("test (part 2)", "failure", &kept[2..]);
        assert!(!explain(&[part, other], &named, &[], 1));
    }

    /// Issue #4336: a timed-out step explains its own job's failure and that of the job that
    /// sums up its parts, and nothing else: not another job, another part whose tests failed, nor
    /// a job whose earlier step failed.
    #[test]
    fn a_timed_out_step_explains_only_its_job_and_the_one_that_sums_up_its_parts() {
        let line = "Tests (part 1 of 5) timed out after 50 minutes";
        let named = steps(line);
        let part = || {
            stopped(job(
                "windows / test-windows (part 1)",
                "failure",
                &[
                    ("Set up job", "success"),
                    ("Tests (part 1 of 5)", "failure"),
                    ("Upload the part's results", "failure"),
                ],
            ))
        };
        let sum = || {
            job(
                "windows / test-windows",
                "failure",
                &[("The jobs it needs", "failure")],
            )
        };
        let passed = || job("image", "success", &[("Build the image", "success")]);
        assert!(explain(&[part(), sum(), passed()], &named, &[], 1));

        let failed = |name: &str, step: &str| job(name, "failure", &[(step, "failure")]);
        for other in [
            failed("image", "Build the image"),
            failed("windows / test-windows (part 2)", "Tests (part 2 of 5)"),
            failed("test-windows", "The jobs it needs"),
            job("lost", "failure", &[]),
        ] {
            let name = other.job.name.clone();
            assert!(!explain(&[part(), sum(), other], &named, &[], 1), "{name}");
        }
        let earlier = job(
            "test (part 1)",
            "failure",
            &[("Build", "failure"), ("Tests (part 1 of 5)", "failure")],
        );
        assert!(!explain(&[earlier], &named, &[], 1));
        assert!(!explain(&[passed()], &named, &[], 1), "no job failed");

        // The build or the gates timed out: the job that sums up the tests fails with them, in
        // its own workflow only, and no other job does.
        let build = steps("Build the Linux tests once timed out after 50 minutes");
        let built = || stopped(failed("test-build", "Build the Linux tests once"));
        let evidence = |name: &str| failed(name, "Evidence (gates, tests, claims)");
        assert!(explain(&[built(), evidence("test")], &build, &[], 1));
        for other in ["windows / test", "test-windows", "image"] {
            assert!(
                !explain(&[built(), evidence(other)], &build, &[], 1),
                "{other}"
            );
        }
        let build = steps("Build the Windows tests once timed out after 50 minutes");
        let built = || {
            stopped(failed(
                "windows / test-windows-build",
                "Build the Windows tests once",
            ))
        };
        assert!(explain(&[built(), sum()], &build, &[], 1));
        for other in ["windows / test", "test-windows", "image"] {
            assert!(
                !explain(&[built(), evidence(other)], &build, &[], 1),
                "{other}"
            );
        }
        let clippy = steps("clippy timed out after 50 minutes");
        for sum in ["test", "test-windows"] {
            let jobs = [stopped(failed("fmt-clippy", "clippy")), evidence(sum)];
            assert!(explain(&jobs, &clippy, &[], 1), "{sum}");
        }

        // The job that sums up shards, one of which GitHub cancelled in the same attempt.
        let cancelled = [Cancelled {
            job: "ux-shard (2)".into(),
            log: false,
            attempt: Some(1),
        }];
        let ux = || failed("ux", "The shards");
        assert!(explain(&[part(), sum(), ux()], &named, &cancelled, 1));
        assert!(!explain(&[part(), sum(), ux()], &named, &cancelled, 2));
    }

    /// Issue #4336: a job that failed by itself at a step named as one that timed out in another
    /// job isn't explained, nor is a job that sums up a timed-out one but failed before the step
    /// that says how the jobs it needs ended.
    #[test]
    fn a_shared_step_name_or_a_sum_that_failed_by_itself_explains_nothing() {
        let failed = |name: &str, step: &str| job(name, "failure", &[(step, "failure")]);
        let step = "Install Linux build dependencies";
        let named = steps(&format!("{step} timed out after 6 minutes"));
        let build = || stopped(failed("test-build", step));
        let gates = || failed("fmt-clippy", step);
        assert!(explain(&[build(), stopped(gates())], &named, &[], 1));
        assert!(!explain(&[build(), gates()], &named, &[], 1));

        let named = steps("Tests (part 1 of 5) timed out after 50 minutes");
        let part = || stopped(failed("test-windows (part 1)", "Tests (part 1 of 5)"));
        for own in ["Run actions/checkout@v7", "Download every part's results"] {
            let sum = job(
                "test-windows",
                "failure",
                &[(own, "failure"), ("The jobs it needs", "failure")],
            );
            assert!(!explain(&[part(), sum], &named, &[], 1), "{own}");
        }
    }
}
