//! The failed tests of a pull request's CI that a review round fixes along with its comments
//! (#4940), by a CI fix's own rules for which checks, logs and tests count.

use super::{
    CiComments, CiLog, CiRerun, FIX_RULES, FailedCheck, FlakeReruns, KnownFlakes, MainFailures,
    SavedFile, Shown, shown_checks,
};
use crate::github::{GithubCredentials, Repeat, Repo, retry_transient};
use crate::pulls::{PullRequests, Status};

/// What a review round reads its pull request's failed tests with.
pub(crate) struct ReviewChecks<'a> {
    /// The step's labels, whose workflows' checks count (see [`super::failed_checks`]).
    pub(crate) labels: &'a [String],
    /// The issues the pull request closes, whose flaky tests are its own to fix.
    pub(crate) closes: &'a [String],
    /// The head's jobs that were run again, by check name.
    pub(crate) reruns: Vec<(String, CiRerun)>,
    /// The head it was made for, whose jobs and earlier head these are.
    pub(crate) head: Option<String>,
    /// The heads before that one whose failed checks count too, while it has no result of them:
    /// for a review round, the one just before it.
    pub(crate) previous: Vec<String>,
    /// The linked repository, and whether the pull request is based on its default branch.
    pub(crate) repository: Option<(Repo, GithubCredentials, bool)>,
    /// Whether it leaves every failed test to a CI fix while a comment in the conversation
    /// limits what that may change: only a CI fix keeps to those limits.
    pub(crate) keeps_limits: bool,
}

/// A comment that limits what a CI fix may change came while a review round's model was fixing
/// failed tests too: its edits are discarded, and it goes on with the threads alone (#4940).
#[derive(Debug)]
pub(crate) struct CiLimited;

impl std::fmt::Display for CiLimited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a comment limited the CI fix while the model was fixing failed tests")
    }
}

impl std::error::Error for CiLimited {}

/// The failed tests a review round fixes: those of its head, and those of the head before it
/// that CI hasn't run again on this one. Failures main shares and known flakes aren't among
/// them, nor is a failure that names no test: a CI fix is for those.
#[derive(Default)]
pub(crate) struct ReviewCi {
    /// The failed checks that name such a test, each with its log: the head's own first.
    failures: Vec<(FailedCheck, CiLog)>,
    /// How many of them are the head's own.
    own: usize,
    /// Each log it read, so that a later look reads only another attempt's.
    read: Vec<(FailedCheck, CiLog)>,
    /// Whether a failed check had no log to read yet.
    unread: bool,
    main: MainFailures,
    flakes: KnownFlakes,
    tests: Vec<String>,
    /// Those that ran by name on the round's checked work, or that nothing here runs.
    ran: Vec<String>,
    /// The tree they ran on: on another one, neither `ran` nor `remaining` says anything.
    ran_on: Option<String>,
    /// Whether the round's edits come from a model told to fix failed tests.
    pub(crate) asked: bool,
    /// The tests that still fail in the round's last try, which pushes its fixes anyway.
    pub(crate) remaining: Vec<String>,
}

impl ReviewCi {
    /// Reads the failed tests as CI reports them now, with `status` read at `head`, without
    /// waiting for any check or log. `named` gives the tests a log says failed. Returns whether
    /// a comment's limit leaves them to a CI fix, those it had before too. On an error it stays
    /// as it was.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn refresh(
        &mut self,
        pulls: &dyn PullRequests,
        share: &str,
        number: u64,
        head: &str,
        status: &Status,
        from: &ReviewChecks<'_>,
        named: impl Fn(&str) -> Vec<String>,
    ) -> anyhow::Result<bool> {
        let mut checks = Vec::new();
        if status.checks_pending_or_failed {
            let failed = retry_transient(Repeat::Safe, || {
                pulls.failed_checks(share, number, head, from.labels)
            })
            .await?;
            let Some(failed) = failed else {
                self.unread = true;
                return Ok(false); // The head moved, which the round finds before it pushes.
            };
            checks.extend(failed.into_iter().filter(|check| {
                !from
                    .reruns
                    .iter()
                    .any(|(name, rerun)| *name == check.name && check.rerun_pending(rerun))
            }));
        }
        let own = checks.len();
        // A round carried onto a merge of its base has the head it started on before this one.
        let previous = match &from.head {
            Some(started) if started != head => std::slice::from_ref(started),
            _ => &from.previous,
        };
        // On a green head too: the check that failed before may not have started there yet.
        for previous in previous {
            if previous == head {
                continue;
            }
            let earlier = retry_transient(Repeat::Safe, || {
                pulls.earlier_failed_checks(share, number, previous, head, from.labels)
            })
            .await?;
            checks.extend(earlier);
        }
        let mut failures = Vec::new();
        let mut of_head = 0;
        let mut unread = false;
        for (at, check) in checks.into_iter().enumerate() {
            let known = self.read.iter().find(|(read, _)| read.same_attempt(&check));
            let log = match known {
                Some((_, log)) => log.clone(),
                // Without a log yet, a later look reads it, or a CI fix.
                None => match pulls.ci_log_now(share, &check).await? {
                    Some(log) => {
                        self.read.push((check.clone(), log.clone()));
                        log
                    }
                    None => {
                        unread = true;
                        continue;
                    }
                },
            };
            if log.github_failure.is_none() && !named(&log.text).is_empty() {
                of_head += usize::from(at < own);
                failures.push((check, log));
            }
        }
        let mut flakes = FlakeReruns::default();
        let mut main = MainFailures::default();
        if let Some((repo, creds, default_base)) = &from.repository
            && failures.iter().any(|(check, _)| check.on_actions())
        {
            let logs: Vec<_> = failures.iter().map(|(check, log)| (check, log)).collect();
            flakes.classify(repo, creds, from.closes, &logs).await?;
            if *default_base {
                main = MainFailures::read(repo, creds, from.closes, &failures).await?;
            }
        }
        let flakes = flakes.known;
        let mut at = 0;
        let mut own = of_head;
        failures.retain(|(check, log)| {
            let counts = !main.checks.contains(&check.name)
                && !named(&flakes.for_fix(&main.for_fix(&log.text))).is_empty();
            own -= usize::from(!counts && at < of_head);
            at += 1;
            counts
        });
        let mut limited = false;
        if from.keeps_limits
            && !(failures.is_empty() && self.tests.is_empty() && !self.asked)
            && let Some((repo, creds, _)) = &from.repository
            && let Some(tip) = &status.head
        {
            let limits = retry_transient(Repeat::Safe, || {
                Box::pin(CiComments::read(repo, creds, &tip.id, head, None))
            })
            .await?;
            limited = limits.holds();
            if limited {
                failures.clear();
                own = 0;
            }
        }
        self.failures = failures;
        self.own = own;
        self.unread = unread;
        self.main = main;
        self.flakes = flakes;
        self.tests = distinct(named(&self.fix_logs()));
        self.forget_passed();
        Ok(limited)
    }

    /// Forgets the runs by name here of the tests that CI no longer says failed: one that fails
    /// again later runs again. A failed check without a log may still name them.
    fn forget_passed(&mut self) {
        if self.unread {
            return;
        }
        let tests = &self.tests;
        self.ran.retain(|test| tests.contains(test));
        self.remaining.retain(|test| tests.contains(test));
    }

    /// The failed tests, each once.
    pub(crate) fn tests(&self) -> &[String] {
        &self.tests
    }

    /// The failed tests that CI named since the round's checked work ran the others by name.
    pub(crate) fn not_run(&self) -> Vec<String> {
        let ran = |test: &&String| !self.ran.contains(test);
        self.tests.iter().filter(ran).cloned().collect()
    }

    /// Notes that the round's checked work, `tree`, ran each failed test by name, as far as it
    /// can.
    pub(crate) fn note_run(&mut self, tree: &str) {
        self.ran.clone_from(&self.tests);
        self.ran_on = Some(tree.to_owned());
    }

    /// The round pushes `tree`: what the failed tests did on another one, such as the work
    /// before its base was merged in, no longer counts. Returns those that ran there.
    pub(crate) fn push_tree(&mut self, tree: &str) -> Vec<String> {
        if self.ran_on.as_deref() == Some(tree) {
            return Vec::new();
        }
        self.remaining.clear();
        std::mem::take(&mut self.ran)
    }

    /// Whether it read the log of each failed check, as far as GitHub says which failed.
    pub(crate) fn all_read(&self) -> bool {
        !self.unread
    }

    /// Whether `test`, by its full name or its function's alone, is among the failed ones.
    pub(crate) fn fails(&self, test: &str) -> bool {
        let function = |name: &str| name.rsplit("::").next().map(str::to_owned);
        self.tests.iter().any(|t| function(t) == function(test))
    }

    /// Its failed checks' logs without what main shares or a known flake failed, which select
    /// the tests to run.
    pub(crate) fn fix_logs(&self) -> String {
        let logs: Vec<String> = self
            .failures
            .iter()
            .map(|(_, log)| {
                let text = self.main.for_fix(&log.text);
                self.flakes.for_fix(&text).into_owned()
            })
            .collect();
        logs.join("\n")
    }

    /// Each failed check's name and log, for [`super::save_logs`].
    pub(crate) fn logs(&self) -> Vec<(&str, &CiLog)> {
        let logs = self.failures.iter();
        logs.map(|(check, log)| (check.name.as_str(), log))
            .collect()
    }

    /// The name a round has on its card, `round`, with how many failed tests it fixes: `nth`
    /// ("2 of 3") makes it "review round 2 of 3, with 2 failed tests (...)".
    pub(crate) fn card(&self, round: &str, nth: &str) -> String {
        let tests = match self.tests.len() {
            0 => return round.to_owned(),
            1 => "1 failed test".to_owned(),
            count => format!("{count} failed tests"),
        };
        round.replacen(" (", &format!(" {nth}, with {tests} ("), 1)
    }

    /// What the round's prompt says of the failed tests, and CI's evidence of them as data,
    /// with the files the round `saved` of each check. None without a failed test.
    pub(crate) fn prompt(&self, saved: &[Vec<SavedFile>]) -> Option<(String, String)> {
        if self.tests.is_empty() {
            return None;
        }
        let shown: Vec<(&FailedCheck, &CiLog, &[SavedFile])> = self
            .failures
            .iter()
            .enumerate()
            .map(|(at, (check, log))| (check, log, saved.get(at).map_or(&[][..], Vec::as_slice)))
            .collect();
        let Shown {
            host,
            cli,
            read,
            content,
        } = shown_checks(&shown);
        let count = self.failures.len();
        let earlier = match (self.own, count - self.own) {
            (_, 0) => String::new(),
            (0, _) => "\nThey failed on the head before this one, which CI hasn't checked again \
                       yet: this head may have fixed them already."
                .to_owned(),
            (own, _) => format!(
                "\nFailed checks {} to {count} failed on the head before this one, which CI \
                 hasn't checked again yet: this head may have fixed them already.",
                own + 1
            ),
        };
        let scope = self.main.guidance() + &self.flakes.guidance();
        let tests = if self.tests.len() == 1 {
            "a failed test"
        } else {
            "failed tests"
        };
        Some((
            format!(
                "## Failed tests

CI also reports {tests} on this pull request. Fix the cause in this worktree too, together with \
the comments: one push publishes both. {FIX_RULES}{scope}{earlier}
The worker runs the failed tests by name before it pushes. Fix them even if you fix no thread; \
the JSON list answers only the threads.
`{cli}` and {host} credentials aren't available to you: {read}"
            ),
            content,
        ))
    }
}

/// `tests` without a bare name that another one gives with its path.
fn distinct(tests: Vec<String>) -> Vec<String> {
    let longer = |test: &String| {
        let path = format!("::{test}");
        tests.iter().any(|other| other.ends_with(&path))
    };
    tests.iter().filter(|test| !longer(test)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #4940: two logs may name one test by its path and by its function alone.
    #[test]
    fn a_review_rounds_card_counts_each_failed_test_once() {
        let round = "review round (review rounds 2 of 3, CI fixes 1 of 2)";
        let card = |tests: &[&str]| {
            let tests = tests.iter().map(|&test| test.to_owned()).collect();
            let ci = ReviewCi {
                tests: distinct(tests),
                ..ReviewCi::default()
            };
            ci.card(round, "2 of 3")
        };
        assert_eq!(card(&[]), round);
        assert_eq!(
            card(&["shares::tests::keeps", "keeps"]),
            "review round 2 of 3, with 1 failed test (review rounds 2 of 3, CI fixes 1 of 2)"
        );
        assert_eq!(
            card(&["keeps", "shares::tests::keeps", "tests/menu.test.cjs"]),
            "review round 2 of 3, with 2 failed tests (review rounds 2 of 3, CI fixes 1 of 2)"
        );
    }
}
