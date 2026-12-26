//! Finding saved evidence runs (#2499), as `GET /api/runs` does: by words, verdict, plan,
//! schedule and time, a page at a time, newest first, with how many runs match in all.

use chrono::{DateTime, Utc};

use super::RunSummary;
use crate::list_query;

/// A run's verdict, as `verdict` names them.
pub const VERDICTS: &[(&str, Verdict)] = &[
    ("pass", Verdict::Pass),
    ("fail", Verdict::Fail),
    ("none", Verdict::None),
    ("pr", Verdict::Pr),
];

/// A run's verdict, as the web UI's Evidence runs list shows it: its pull request's checks
/// passed (a run with no claims), else every claim proven, a claim not, or no claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    None,
    Pr,
}

impl Verdict {
    pub fn of(run: &RunSummary) -> Self {
        if run.pull_request_checks_passed {
            Self::Pr
        } else if run.claims == 0 {
            Self::None
        } else if run.passed {
            Self::Pass
        } else {
            Self::Fail
        }
    }
}

/// Which runs a search keeps: each of its words, one of its verdicts, its plan's, and started
/// in its time. What it leaves empty keeps every run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub words: Vec<String>,
    pub verdicts: Vec<Verdict>,
    /// The plan's ID (the number on its card in the web UI).
    pub plan: Option<u64>,
    /// Exact schedule names, or `*` for any named schedule.
    pub schedules: Vec<String>,
    /// Started from this time on, in Unix milliseconds.
    pub since_ms: Option<u64>,
    /// Started before this time.
    pub until_ms: Option<u64>,
}

impl Filter {
    /// The filter `GET /api/runs` asks for: `q` its words, `verdict` a list separated by commas,
    /// `plan` a plan's ID, `since` and `until` times (see [`list_query::time_ms`]). One that
    /// isn't what it takes is refused, saying why.
    pub fn of_query(
        q: Option<&str>,
        verdict: Option<&str>,
        plan: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Self, String> {
        let plan = plan
            .map(str::trim)
            .filter(|plan| !plan.is_empty())
            .map(|plan| {
                plan.parse::<u64>()
                    .map_err(|_| format!("plan is a plan's ID, a number like 12, not {plan:?}"))
            })
            .transpose()?;
        Ok(Self {
            words: list_query::words(q),
            verdicts: list_query::one_of("verdict", verdict, VERDICTS)?,
            plan,
            schedules: Vec::new(),
            since_ms: list_query::time_ms("since", since, now)?,
            until_ms: list_query::time_ms("until", until, now)?,
        })
    }

    /// The `schedule` list refers to saved names, not just schedules that still exist.
    pub fn with_schedules(mut self, names: Option<&str>) -> Result<Self, String> {
        for name in names.unwrap_or_default().split(',').map(str::trim) {
            if name.is_empty() {
                continue;
            }
            if name != "*" && !crate::profile::name_ok(name) {
                return Err(format!("invalid schedule name {name:?}"));
            }
            self.schedules.push(name.to_owned());
        }
        Ok(self)
    }

    /// Whether it keeps `run`. Its words are looked for in the run's id, title, schedule,
    /// plan ("plan 12") and the run it resumes.
    pub fn matches(&self, run: &RunSummary) -> bool {
        let started = run.started_unix.saturating_mul(1000);
        (self.verdicts.is_empty() || self.verdicts.contains(&Verdict::of(run)))
            && self.plan.is_none_or(|plan| run.plan == Some(plan))
            && (self.schedules.is_empty()
                || run
                    .schedule
                    .as_ref()
                    .is_some_and(|name| self.schedules.iter().any(|s| s == "*" || s == name)))
            && self.since_ms.is_none_or(|since| started >= since)
            && self.until_ms.is_none_or(|until| started < until)
            && (self.words.is_empty() || {
                let plan = run
                    .plan
                    .map_or_else(String::new, |plan| format!("plan {plan}"));
                let resumes = run.resumes.as_deref().unwrap_or_default();
                let schedule = run.schedule.as_deref().unwrap_or_default();
                let haystack = format!("{}\n{}\n{plan}\n{resumes}\n{schedule}", run.id, run.title);
                list_query::has_words(&haystack.to_lowercase(), &self.words)
            })
    }
}

/// A page of runs, newest first; how many runs the search keeps in all; and the cursor of the
/// page before it, the id of its oldest run, none when no older run matches.
#[derive(Debug)]
pub struct Page {
    pub runs: Vec<RunSummary>,
    pub total: usize,
    pub next: Option<String>,
}

/// Of `runs`, newest first as [`super::RunRecord::list`] has them, the newest `limit` that
/// `filter` keeps and are older than the run `before` (a page's [`Page::next`]; none: the
/// newest). No `limit`: every one. Only the runs on the page are copied.
pub fn page<'a>(
    runs: impl IntoIterator<Item = &'a RunSummary>,
    filter: &Filter,
    before: Option<&str>,
    limit: Option<usize>,
) -> Page {
    let (mut total, mut more) = (0, false);
    let mut older = Vec::new();
    for run in runs.into_iter().filter(|r| filter.matches(r)) {
        total += 1;
        if before.is_some_and(|before| run.id.as_str() >= before) {
            continue;
        }
        if limit.is_some_and(|limit| older.len() >= limit) {
            more = true;
        } else {
            older.push(run.clone());
        }
    }
    let next = if more {
        older.last().map(|run| run.id.clone())
    } else {
        None
    };
    Page {
        runs: older,
        total,
        next,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: &str, title: &str, plan: Option<u64>, verdict: Verdict) -> RunSummary {
        RunSummary {
            id: id.into(),
            schedule: None,
            title: title.into(),
            started_unix: id[..3].parse().unwrap(),
            passed: verdict == Verdict::Pass,
            pull_request_checks_passed: verdict == Verdict::Pr,
            proven: 0,
            claims: if matches!(verdict, Verdict::None | Verdict::Pr) {
                0
            } else {
                2
            },
            steps: 1,
            steps_done: 1,
            step_outcomes: Default::default(),
            resumes: None,
            resumed_by: Vec::new(),
            plan,
            resumes_plan: None,
            state: None,
        }
    }

    /// Ten runs, newest first, their ids their start (seconds) then a letter.
    fn runs() -> Vec<RunSummary> {
        use Verdict as V;
        let mut runs = vec![
            run("100-a", "Fix the login page", Some(1), V::Pass),
            run("200-b", "Docs for the API", Some(2), V::Fail),
            run("300-c", "Fix the CI job", Some(1), V::None),
            run("400-d", "Bump deps", None, V::Pr),
            run("500-e", "Fix flaky test", Some(12), V::Fail),
            run("600-f", "Docs typo", Some(2), V::Pass),
            run("700-g", "Refactor the parser", Some(3), V::Fail),
            run("800-h", "Fix login again", Some(1), V::Pass),
            run("900-i", "Release notes", None, V::None),
            run("999-j", "Fix the login page", Some(1), V::Fail),
        ];
        runs.reverse();
        runs
    }

    fn ids(page: &Page) -> Vec<&str> {
        page.runs.iter().map(|run| &run.id[4..]).collect()
    }

    #[test]
    fn scheduled_runs_filter_before_paging_and_combine_with_verdicts() {
        let mut runs = runs();
        runs[1].schedule = Some("smoke".into());
        runs[2].schedule = Some("night".into());
        runs[3].schedule = Some("smoke".into());
        let any = Filter::default().with_schedules(Some("*")).unwrap();
        let first = page(&runs, &any, None, Some(2));
        assert_eq!(first.total, 3);
        assert_eq!(ids(&first), ["i", "h"]);
        let older = page(&runs, &any, first.next.as_deref(), Some(2));
        assert_eq!(ids(&older), ["g"]);
        let failed = filter("", "fail", "", "", "")
            .with_schedules(Some("night,smoke"))
            .unwrap();
        assert_eq!(ids(&page(&runs, &failed, None, None)), ["g"]);
        assert!(Filter::default().with_schedules(Some("bad name")).is_err());
    }

    fn filter(q: &str, verdict: &str, plan: &str, since: &str, until: &str) -> Filter {
        let given = |text: &str| Some(text.to_owned()).filter(|text| !text.is_empty());
        Filter::of_query(
            given(q).as_deref(),
            given(verdict).as_deref(),
            given(plan).as_deref(),
            given(since).as_deref(),
            given(until).as_deref(),
            Utc::now(),
        )
        .unwrap()
    }

    /// #2499: the runs API's search keeps the runs with each of its words (in the run's id,
    /// title or plan), of its verdicts (pass, fail, none, pr), of its plan and started in its
    /// time, says how many match in all; and refuses a verdict or plan it can't read.
    #[test]
    fn the_runs_search_keeps_runs_by_words_verdict_plan_and_time() {
        let found = |filter: &Filter| {
            let page = page(&runs(), filter, None, None);
            let ids: Vec<String> = ids(&page).into_iter().map(Into::into).collect();
            (ids, page.total)
        };
        let all = found(&Filter::default());
        assert_eq!(all.1, 10);
        assert_eq!(all.0, ["j", "i", "h", "g", "f", "e", "d", "c", "b", "a"]);
        assert_eq!(
            found(&filter("LOGIN fix", "", "", "", "")).0,
            ["j", "h", "a"]
        );
        assert_eq!(found(&filter("plan 12", "", "", "", "")).0, ["e"]);
        assert_eq!(found(&filter("300-c", "", "", "", "")).0, ["c"]);
        assert_eq!(found(&filter("", "pass", "", "", "")).0, ["h", "f", "a"]);
        assert_eq!(
            found(&filter("", "fail", "", "", "")).0,
            ["j", "g", "e", "b"]
        );
        assert_eq!(found(&filter("", "none", "", "", "")).0, ["i", "c"]);
        assert_eq!(found(&filter("", "pr", "", "", "")).0, ["d"]);
        assert_eq!(found(&filter("", "pr,none", "", "", "")).0, ["i", "d", "c"]);
        assert_eq!(found(&filter("", "", "1", "", "")).0, ["j", "h", "c", "a"]);
        // Since is in, until is not: times in Unix milliseconds.
        assert_eq!(
            found(&filter("", "", "", "300000", "600000")).0,
            ["e", "d", "c"]
        );
        assert_eq!(
            found(&filter("fix", "fail", "1", "", "")),
            (vec!["j".to_owned()], 1)
        );

        let now = Utc::now();
        let refused = |verdict, plan| {
            Filter::of_query(None, Some(verdict), Some(plan), None, None, now).unwrap_err()
        };
        assert_eq!(
            refused("passed", ""),
            "verdict is one of pass, fail, none, pr, not \"passed\""
        );
        assert_eq!(
            refused("", "twelve"),
            "plan is a plan's ID, a number like 12, not \"twelve\""
        );
    }

    /// #2499: pages of runs go back through every run the search keeps, newest first: each
    /// page's cursor, the id of its oldest run, gives the next older one, with no run twice
    /// and none left out, the total the same on each, and the last page has no cursor.
    #[test]
    fn runs_pages_go_back_through_every_run_with_the_total_on_each() {
        let pages = |filter: &Filter, limit: usize| {
            let (mut seen, mut before, mut count) = (Vec::new(), None::<String>, 0);
            loop {
                let page = page(&runs(), filter, before.as_deref(), Some(limit));
                assert!(page.runs.len() <= limit);
                count += 1;
                seen.extend(ids(&page).into_iter().map(str::to_owned));
                let total = page.total;
                match page.next {
                    Some(next) => before = Some(next),
                    None => return (seen, count, total),
                }
            }
        };
        let all: Vec<String> = ["j", "i", "h", "g", "f", "e", "d", "c", "b", "a"]
            .map(str::to_owned)
            .to_vec();
        assert_eq!(pages(&Filter::default(), 3), (all.clone(), 4, 10));
        assert_eq!(pages(&Filter::default(), 5), (all.clone(), 2, 10));
        assert_eq!(pages(&Filter::default(), 200), (all, 1, 10));
        let fixes = filter("fix", "", "", "", "");
        let fixed: Vec<String> = ["j", "h", "e", "c", "a"].map(str::to_owned).to_vec();
        assert_eq!(pages(&fixes, 2), (fixed, 3, 5));
        let first = page(&runs(), &Filter::default(), None, Some(4));
        assert_eq!(
            (ids(&first), first.next.as_deref()),
            (vec!["j", "i", "h", "g"], Some("700-g"))
        );
        let gone = page(&runs(), &Filter::default(), Some("000"), Some(4));
        assert!(gone.runs.is_empty() && gone.next.is_none() && gone.total == 10);
    }
}
