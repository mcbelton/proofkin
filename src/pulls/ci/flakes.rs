//! Known flakes on a pull request (#3617). Compare whole logs, not the excerpts
//! shown to the model: a single other failure still needs the usual CI fix.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;

use super::{CiLog, CiRerun, FailedCheck, has_failed_test, named_failures, same_test};
use crate::github::{GithubCredentials, Repeat, Repo, retry_transient};
use crate::plan::conventions::{Conventions, FILE};

#[derive(Default)]
pub(crate) struct KnownFlakes {
    /// Test id to the issues or convention that named it.
    tests: BTreeMap<String, BTreeSet<String>>,
}

impl KnownFlakes {
    pub(crate) async fn check(
        &mut self,
        repo: &Repo,
        creds: &GithubCredentials,
        failures: &[(FailedCheck, CiLog)],
    ) -> Result<Vec<(String, CiRerun)>> {
        if self.tests.is_empty() && !has_failed_test(failures) {
            return Ok(Vec::new());
        }
        let mut known = Self::default();
        if let Some(conventions) = Conventions::read(&repo.path)? {
            for id in conventions.flaky {
                known.tests.entry(id).or_default().insert(FILE.to_owned());
            }
        }
        let issues = retry_transient(Repeat::Safe, || {
            crate::fix_main::flaky_tests(creds, &repo.slug)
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

    /// Keep only flakes seen on this head, including the ones that prompted a re-run
    /// if it now fails differently. A closed issue no longer protects a test.
    fn compare(
        &mut self,
        mut known: Self,
        failures: &[(FailedCheck, CiLog)],
    ) -> Vec<(String, CiRerun)> {
        let mut jobs = Vec::new();
        if known.tests.is_empty() {
            self.tests.clear();
            return jobs;
        }
        let mut seen = BTreeSet::new();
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
            let complete = named_failures(log.failure_log(), |name, qualified| {
                if qualified {
                    if known.tests.contains_key(&name) {
                        matched.insert(name);
                    } else {
                        only_flakes = false;
                    }
                } else {
                    let mut found = false;
                    for id in known
                        .tests
                        .keys()
                        .filter(|id| **id == name || same_test((id, true), (&name, false)))
                    {
                        matched.insert(id.clone());
                        found = true;
                    }
                    only_flakes &= found;
                }
            });
            only_flakes &= complete;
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
                jobs.push(check.reran(format!("only on {what}: {tests}")));
            }
            seen.extend(matched);
        }
        known
            .tests
            .retain(|id, _| seen.contains(id) || self.tests.contains_key(id));
        *self = known;
        if !only_flakes {
            jobs.clear();
        }
        jobs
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_failure_past_the_reports_excerpt_prevents_a_flake_rerun() {
        let mut check = FailedCheck::named("test");
        check.job = Some((1_u64.try_into().unwrap(), 2_u64.try_into().unwrap()));
        let report = format!(
            "TEST FAILED ui::opens\n{}TEST FAILED ui::new",
            "    output\n".repeat(200)
        );
        let log = CiLog::from_report(&report);
        assert!(!log.text.contains("ui::new"));
        let mut known = KnownFlakes::default();
        known
            .tests
            .insert("ui::opens".into(), BTreeSet::from(["#42".into()]));
        let mut flakes = KnownFlakes::default();
        assert!(flakes.compare(known, &[(check, log)]).is_empty());
        assert!(flakes.guidance().contains("`ui::opens` (#42)"));
    }
}
