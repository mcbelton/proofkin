//! The merge hold of Fix main first (#1879): while a real `P0` issue is open in a repository the
//! boss links, it merges no other pull request there ([`State::holds`]). That is one it took, or
//! one it left to another agent of the owner once that agent found it real (#2435, see
//! [`super::takers`]). A pull request whose Closes names one of those issues fixes main, and
//! merges, as does one of a plan that tracks its run on such an issue (see [`tracked`]), or that
//! the boss follows as such an issue's plan (see [`State::follows`]); one
//! its owner released with Merge anyway merges too (kept with its plan run, see
//! [`crate::plan::RunPauses::merge_anyway`]). The held ones keep their place in their merge
//! queue, and go on in their order once the issue closes. A flaky issue holds nothing: the
//! triage removed its `P0`. Nor does an urgent one, a person's that names no failed run on the
//! default branch.
//!
//! An automatic release holds the other merges too while its version bump merges
//! ([`release_holding`]), but never the fix of an open issue: neither waits for the other.
//!
//! What the Health card and a plan's card show of it comes from here too ([`health`],
//! [`issue_of_plan`]).

use serde::{Deserialize, Serialize};

use super::{State, Verdict, key};
use crate::plan::Plan;
use crate::profile::Profile;
use crate::tracker::WorkRepos;

/// What the card of a held pull request says, and its merge's reason: "held: main is failing
/// (#7)".
pub fn held_words(issue: u64) -> String {
    format!("held: main is failing (#{issue})")
}

/// Whether issue reference `reference` (`owner/repo#N`) names issue `number` of `slug`.
pub(super) fn names(reference: &str, slug: &str, number: u64) -> bool {
    reference
        .rsplit_once('#')
        .is_some_and(|(repo, n)| repo.eq_ignore_ascii_case(slug) && n.parse() == Ok(number))
}

impl State {
    /// The open real issue of `slug` that holds the merge of a pull request whose Closes lines
    /// name `closes` (`owner/repo#N`): the first, by number. None when main isn't really failing
    /// there, or when the pull request closes one of its open real issues: it fixes main. An
    /// open issue left to another agent counts once that agent found it real.
    pub fn holds(&self, slug: &str, closes: &[String]) -> Option<u64> {
        let left = self
            .repos
            .get(&key(slug))
            .into_iter()
            .flat_map(|issues| issues.others.iter())
            .filter(|(_, other)| other.verdict == Some(Verdict::Real))
            .map(|(number, _)| *number);
        let mut real: Vec<u64> = self
            .open_issues(slug)
            .into_iter()
            .filter(|(_, taken)| taken.verdict == Some(Verdict::Real))
            .map(|(number, _)| number)
            .chain(left)
            .collect();
        real.sort_unstable();
        let first = *real.first()?;
        let fixes = real
            .iter()
            .any(|number| closes.iter().any(|r| names(r, slug, *number)));
        (!fixes).then_some(first)
    }

    /// Whether the boss follows run `run`, of a plan it didn't start, as the plan of an open real
    /// issue of `slug` (#3851): it starts no other, so the run's pull requests fix main, whatever
    /// their Closes name.
    pub fn follows(&self, slug: &str, run: &str) -> bool {
        self.open_issues(slug).into_iter().any(|(_, taken)| {
            let plan = taken.plan.as_ref().filter(|plan| plan.followed);
            taken.verdict == Some(Verdict::Real) && plan.is_some_and(|plan| plan.run == run)
        })
    }

    /// Whether a pull request of plan run `run`, whose Closes lines name `closes`, fixes an open
    /// issue of `slug` that this agent, or another of the owner, took: a real one, or one a
    /// release opened for its own failure.
    fn fixes(&self, slug: &str, closes: &[String], run: Option<&str>) -> bool {
        let left = self.repos.get(&key(slug)).into_iter();
        let mut left = left.flat_map(|issues| issues.others.keys().copied());
        let named = |number| closes.iter().any(|r| names(r, slug, number));
        left.any(named)
            || self.open_issues(slug).into_iter().any(|(number, _)| {
                let plan = self.plan_for(slug, number);
                named(number) || plan.is_some_and(|plan| run == Some(plan.run.as_str()))
            })
    }
}

/// Why an automatic release of `slug` holds the merge of pull request `number` of plan run `run`,
/// whose Closes lines name `closes`, if it does: the release's version bump is about to merge
/// (#4743). The bump itself isn't held, nor is a fix that a release may wait for.
pub(crate) fn release_holding(
    profile: &Profile,
    slug: &str,
    number: Option<u64>,
    closes: &[String],
    run: Option<&str>,
) -> Option<String> {
    let release = crate::repo_lessons::release_flow::merging(profile, slug).ok()??;
    let bump = number == Some(release.pull) || (run.is_some() && run == release.run.as_deref());
    let its_fix = release
        .fixed_by
        .is_some_and(|issue| closes.iter().any(|r| names(r, slug, issue)));
    if bump || its_fix || State::load(profile).ok()?.fixes(slug, closes, run) {
        return None;
    }
    Some(format!(
        "held: release v{} is merging its version bump (#{})",
        release.version, release.pull
    ))
}

/// [`State::holds`] for `profile`'s boss: none while Fix main first is turned off. An agent on
/// which it is off by default, a worker, holds none either: its looks stop watching the issues
/// it took, and forget what the agents it left issues to found (see [`super::look`]). An
/// unreadable `fix-main.json` holds nothing: the boss's looks, which read it too, say why.
pub fn holding(profile: &Profile, slug: &str, closes: &[String]) -> Option<u64> {
    holding_run(profile, slug, closes, None)
}

/// [`holding`] for a pull request of plan run `run`: none either when the boss follows that run
/// (see [`State::follows`]).
pub fn holding_run(
    profile: &Profile,
    slug: &str,
    closes: &[String],
    run: Option<&str>,
) -> Option<u64> {
    if profile.config.fix_main_first_off {
        return None;
    }
    let state = State::load(profile).ok()?;
    if run.is_some_and(|run| state.follows(slug, run)) {
        return None;
    }
    state.holds(slug, closes)
}

/// The issue plan `plan`, whose run works in `repos`, tracks its run on (`track: #N`),
/// as `owner/repo#N`, if it names one on the profile's own host, where Fix main first takes
/// issues: its pull requests fix it, though their Closes name the run's step issues instead
/// (#3851).
pub fn tracked(profile: &Profile, plan: &Plan, repos: &WorkRepos) -> Option<String> {
    let issue = plan.run_issue()?;
    let on = crate::tracker::run_tracker(profile, plan, repos)
        .ok()
        .flatten()?;
    on.host
        .eq_ignore_ascii_case(&crate::tracker::own_host(profile))
        .then(|| format!("{}#{}", on.slug, issue.number()))
}

/// A line of the Health card about a repository's main (see [`health`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Health {
    /// The repository (`owner/name`, in lower case) and its issue.
    pub repo: String,
    pub issue: u64,
    pub url: String,
    pub verdict: Verdict,
    /// The plan that fixes it, if it started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<u64>,
    /// For a real break: how many pull requests it holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<usize>,
    /// "main is failing (#7): plan 41, 2 pull requests held", "main is failing (#7): another
    /// agent took it, 2 pull requests held", or "flaky: #8".
    pub text: String,
}

/// What the Health card says of the mains of the repositories the boss took `P0` issues of: for
/// each repository whose main is really failing, the issue that holds its merges, the plan that
/// fixes it (that of another agent, for an issue left to it) and how many pull requests
/// `held(repo, issue)` counts; then each flaky issue whose plan hasn't started yet, or waits or
/// runs (its run among `live`), but one that closed before its plan started.
pub fn health(state: &State, live: &[String], held: impl Fn(&str, u64) -> usize) -> Vec<Health> {
    let mut lines = Vec::new();
    for (repo, issues) in &state.repos {
        let Some(issue) = state.holds(repo, &[]) else {
            continue;
        };
        let (url, plan, planned) = match issues.issues.get(&issue) {
            Some(taken) => {
                let joined = taken.joined.and_then(|other| issues.issues.get(&other));
                let plan = taken
                    .plan
                    .as_ref()
                    .or_else(|| joined.and_then(|t| t.plan.as_ref()))
                    .map(|p| p.plan);
                let planned =
                    plan.map_or_else(|| "no plan yet".to_owned(), |p| format!("plan {p}"));
                (taken.url.clone(), plan, planned)
            }
            None => {
                let url = issues.others.get(&issue).map(|other| other.url.clone());
                (
                    url.unwrap_or_default(),
                    None,
                    "another agent took it".to_owned(),
                )
            }
        };
        let count = held(repo, issue);
        let pulls = if count == 1 {
            "pull request"
        } else {
            "pull requests"
        };
        lines.push(Health {
            repo: repo.clone(),
            issue,
            url,
            verdict: Verdict::Real,
            plan,
            held: Some(count),
            text: format!("main is failing (#{issue}): {planned}, {count} {pulls} held"),
        });
    }
    for (repo, issues) in &state.repos {
        for (issue, taken) in &issues.issues {
            let running = match &taken.plan {
                Some(plan) => live.contains(&plan.run),
                None => !taken.dropped,
            };
            if taken.verdict == Some(Verdict::Flaky) && running {
                lines.push(Health {
                    repo: repo.clone(),
                    issue: *issue,
                    url: taken.url.clone(),
                    verdict: Verdict::Flaky,
                    plan: taken.plan.as_ref().map(|p| p.plan),
                    held: None,
                    text: format!("flaky: #{issue}"),
                });
            }
        }
    }
    lines
}

/// The `P0` issue a plan was drafted from, as the plan's card shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanIssue {
    /// Its repository (`owner/name`) and number, and its page.
    pub repo: String,
    pub issue: u64,
    pub url: String,
    /// What the triage found, once it found it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
}

/// The `P0` issue the boss took that plan `plan`, whose run works in `repos`, works on, if it
/// works on one: the first issue it names (see [`crate::tracker::issues_in_run`]), when that is
/// on the profile's own host.
pub fn issue_of_plan(profile: &Profile, plan: &Plan, repos: &WorkRepos) -> Option<PlanIssue> {
    let tracker = crate::tracker::plans_tracker(profile, plan, repos)
        .ok()
        .flatten();
    let named = crate::tracker::issues_in_run(profile, plan, repos, tracker.as_ref(), |_| None);
    let own = crate::tracker::own_host(profile);
    let first = named.into_iter().next()?;
    if !first.repo.host.eq_ignore_ascii_case(&own) {
        return None;
    }
    let (repo, number) = (first.repo.slug, first.number);
    let state = State::load(profile).ok()?;
    let taken = state.repos.get(&key(&repo))?.issues.get(&number)?;
    Some(PlanIssue {
        repo,
        issue: number,
        url: taken.url.clone(),
        verdict: taken.verdict,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fix_main::{Issues, PlanRef, Source, Taken};
    use crate::plan::Priority;

    fn taken(verdict: Verdict, open: bool, plan: Option<(u64, &str)>) -> Taken {
        Taken {
            title: "CI is failing on main".into(),
            url: "https://github.com/acme/app/issues/7".into(),
            taken_ms: 1,
            source: Source::Workflow { run: 100 },
            open,
            labels: Vec::new(),
            commented: true,
            verdict: Some(verdict),
            answer: None,
            told: true,
            labeled: false,
            rerun: None,
            facts: None,
            cancelled: Vec::new(),
            only_cancelled: false,
            timed_out: Vec::new(),
            only_timed_out: false,
            joined: None,
            fix: None,
            plan: plan.map(|(plan, run)| PlanRef {
                plan,
                run: run.into(),
                priority: Priority::Urgent,
                followed: false,
                untold: false,
            }),
            dropped: false,
            problem: None,
            real_ms: None,
            revert: None,
            overdue_told: false,
            stuck_told: false,
            no_merge_told: false,
            resolved: false,
            comment: None,
            acted_ms: None,
        }
    }

    fn state(issues: Vec<(u64, Taken)>) -> State {
        let mut state = State::default();
        state.repos.insert(
            "acme/app".into(),
            Issues {
                issues: issues.into_iter().collect(),
                ..Issues::default()
            },
        );
        state
    }

    /// A real break's first open issue holds every pull request of its repository but one whose
    /// Closes names one of its open real issues; a closed one, or another repository's, holds
    /// nothing.
    #[test]
    fn a_real_break_holds_every_pull_request_but_one_that_closes_its_issue() {
        let mut joined = taken(Verdict::Real, true, None);
        joined.joined = Some(7);
        let now = state(vec![
            (7, taken(Verdict::Real, true, Some((41, "run-41")))),
            (8, joined),
        ]);
        assert_eq!(now.holds("acme/app", &[]), Some(7));
        assert_eq!(now.holds("Acme/App", &["acme/lib#7".into()]), Some(7));
        assert_eq!(now.holds("acme/app", &["Acme/App#7".into()]), None);
        assert_eq!(now.holds("acme/app", &["acme/app#8".into()]), None);
        assert_eq!(now.holds("acme/lib", &[]), None);
        let closed = state(vec![(7, taken(Verdict::Real, false, None))]);
        assert_eq!(closed.holds("acme/app", &[]), None);

        let lines = health(&now, &[], |repo, issue| {
            assert_eq!((repo, issue), ("acme/app", 7));
            2
        });
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(
            lines[0].text,
            "main is failing (#7): plan 41, 2 pull requests held"
        );
    }

    /// Only the run the boss follows as an open real issue's plan is let through the hold for it:
    /// not the boss's own plan, whose pull request names the issue, nor another run, nor in
    /// another repository, nor once the issue closed.
    #[test]
    fn only_the_run_followed_as_an_open_real_issues_plan_is_let_through() {
        let on = |verdict, open, followed| {
            let mut issue = taken(verdict, open, Some((9, "run-9")));
            issue.plan.as_mut().unwrap().followed = followed;
            state(vec![(7, issue)])
        };
        let now = on(Verdict::Real, true, true);
        assert!(now.follows("Acme/App", "run-9"));
        assert!(!now.follows("acme/app", "run-10"));
        assert!(!now.follows("acme/lib", "run-9"));
        assert!(!on(Verdict::Real, true, false).follows("acme/app", "run-9"));
        assert!(!on(Verdict::Real, false, true).follows("acme/app", "run-9"));
        assert!(!on(Verdict::Flaky, true, true).follows("acme/app", "run-9"));
    }

    /// A flaky issue holds nothing, and the Health card says "flaky: #N" while its plan waits
    /// or runs, not once it ended.
    #[test]
    fn a_flaky_issue_holds_nothing_and_shows_while_its_plan_runs() {
        let now = state(vec![(
            9,
            taken(Verdict::Flaky, false, Some((42, "run-42"))),
        )]);
        assert_eq!(now.holds("acme/app", &[]), None);
        let lines = health(&now, &["run-42".into()], |_, _| 0);
        assert_eq!(
            lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["flaky: #9"]
        );
        assert!(health(&now, &[], |_, _| 0).is_empty());
    }
}
