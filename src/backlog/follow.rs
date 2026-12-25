//! Follow work by run ID, and replacement or combined plans by their issue identities.

use std::collections::HashSet;

use super::*;
use crate::plan::Plan;
use crate::plan::waits::run_problem;
use crate::runs::{RunRecord, index::RunIndex};
use crate::tracker::TrackedRun;

impl ReadyPlan {
    pub(super) fn folded(
        &self,
        profile: &Profile,
        config: &TrackerConfig,
        number: u64,
        board: &HashMap<u64, &Item>,
    ) -> Result<Vec<u64>> {
        // The runner reports a plan it can't parse; don't infer any other work from it.
        let Ok(plan) = Plan::parse(&self.text) else {
            return Ok(Vec::new());
        };
        if !plan.names_issues()
            || plan
                .tracking_host()
                .is_some_and(|h| !h.eq_ignore_ascii_case(&config.host))
        {
            return Ok(Vec::new());
        }
        let default = crate::tracker::plans_repository(profile, &plan)?;
        Ok(
            crate::fix_main::plan_issues(&plan, default.as_deref().or(Some(&config.repo)))
                .into_iter()
                .filter_map(|(repo, n)| {
                    (n != number
                        && repo.eq_ignore_ascii_case(&config.repo)
                        && board.contains_key(&n))
                    .then_some(n)
                })
                .collect(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Saved {
    finished_unix: u64,
    issues: Vec<Issue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Issue {
    host: Option<String>,
    repo: String,
    number: u64,
}

impl Saved {
    pub(crate) fn of(record: &RunRecord) -> Self {
        let plan = Plan::parse(&record.plan_text).ok();
        Self {
            finished_unix: record.finished_unix,
            issues: issues(plan.as_ref(), record.tracked.as_ref(), None),
        }
    }
}

// Use structured references, never mentions in step text, wait: lines or PR numbers.
fn issues(plan: Option<&Plan>, tracked: Option<&TrackedRun>, repo: Option<&str>) -> Vec<Issue> {
    let mut found = Vec::new();
    if let Some(tracked) = tracked {
        if tracked.in_boards() {
            return found;
        }
        for issue in tracked.issue.iter().chain(tracked.steps.values()) {
            if let Some((host, repo)) = issue.location() {
                found.push(Issue {
                    host: Some(host.to_owned()),
                    repo: repo.to_owned(),
                    number: issue.number,
                });
            }
        }
    }
    if let Some(plan) = plan {
        let host = plan
            .tracking_host()
            .or_else(|| found.first()?.host.as_deref())
            .map(str::to_owned);
        let default = plan
            .tracking_repo()
            .or_else(|| tracked?.repo.as_deref())
            .or_else(|| tracked?.issue.as_ref()?.location().map(|(_, repo)| repo))
            .or(repo);
        for (repo, number) in crate::fix_main::plan_issues(plan, default) {
            found.push(Issue {
                host: host.clone(),
                repo,
                number,
            });
        }
    }
    found
}

/// Run IDs sort by launch time, unlike started_unix which a resume inherits.
#[derive(Default)]
pub(super) struct Journal {
    latest: BTreeMap<u64, String>,
    resumes: HashMap<String, String>,
    live: HashSet<String>,
    automatic: HashSet<String>,
}

fn newest(id: &mut String, candidate: &str) {
    if candidate > id.as_str() {
        candidate.clone_into(id);
    }
}

impl Journal {
    pub(super) fn read(
        profile: &Profile,
        key: &str,
        since: u64,
        running: &[Running],
    ) -> Result<Self> {
        let (host, repo) = key.split_once('/').context("invalid backlog repository")?;
        let default_host = profile.github_host();
        let mut journal = Self::default();
        let mut link = |id: &str, parent: &Option<String>| {
            if let Some(parent) = parent {
                newest(journal.resumes.entry(parent.clone()).or_default(), id);
            }
        };
        for plan in running {
            journal.live.insert(plan.run.clone());
            link(&plan.run, &plan.resumes);
            for issue in &plan.issues {
                if issue
                    .repo()
                    .or(plan.repo.as_deref())
                    .is_some_and(|r| r.eq_ignore_ascii_case(repo))
                {
                    newest(journal.latest.entry(issue.number()).or_default(), &plan.run);
                }
            }
        }
        let mut add = |id: &str, issue: &Issue| {
            if issue.repo.eq_ignore_ascii_case(repo)
                && issue
                    .host
                    .as_ref()
                    .or(default_host.as_ref())
                    .is_none_or(|h| h.eq_ignore_ascii_case(host))
            {
                newest(journal.latest.entry(issue.number).or_default(), id);
            }
        };
        // Read checkpoints before the index: a finishing plan moves from one to the other.
        for going in crate::ui::plans_going(&profile.runs_in_progress_dir()) {
            journal.live.insert(going.run_id.clone());
            link(&going.run_id, &going.resumes);
            let plan = Plan::parse(&going.text).ok();
            let default = match &plan {
                Some(plan) if plan.names_issues() && going.tracked.is_none() => {
                    crate::tracker::plans_repository(profile, plan)?
                }
                _ => None,
            };
            for issue in issues(plan.as_ref(), going.tracked.as_ref(), default.as_deref()) {
                add(&going.run_id, &issue);
            }
        }
        let (_, records) = RunIndex::open(&profile.runs_dir()).kept();
        for (id, record) in records {
            if id != record.summary.id {
                continue;
            }
            link(&id, &record.summary.resumes);
            if record.backlog.finished_unix >= since {
                for issue in &record.backlog.issues {
                    add(&id, issue);
                }
            }
            if !profile.config.auto_resume_off && record.auto_resume.is_some() {
                journal.automatic.insert(id);
            }
        }
        Ok(journal)
    }

    fn last<'a>(&'a self, mut id: &'a str) -> Result<&'a str> {
        let mut seen = HashSet::new();
        while let Some(next) = self.resumes.get(id) {
            ensure!(seen.insert(id), "cycle in resumes of {id}");
            id = next;
        }
        Ok(id)
    }

    fn outcome(&self, profile: &Profile, id: &str) -> Result<Option<Outcome>> {
        if self.live.contains(id)
            || (self.automatic.contains(id) && crate::resume::automatic::pending(profile, id))
            || crate::resume::queued::queued(profile, id)?.is_some()
        {
            return Ok(None);
        }
        let dir = profile.runs_dir();
        if !dir.join(id).join("run.json").try_exists()? {
            return Ok(Some(Outcome::Failed(format!(
                "No record of backlog run {id}; check before retrying"
            ))));
        }
        let record = RunRecord::load(&dir, id)?;
        Ok(Some(match run_problem(&record) {
            Some(why) => Outcome::Failed(why),
            None if !record.claims.is_empty() && !record.passed() => {
                Outcome::Failed(record.verdict_line())
            }
            None => Outcome::Passed,
        }))
    }
}

impl Run {
    pub(super) fn follow(&mut self, profile: &Profile, journal: &Journal) -> Result<()> {
        let mut ids = self.runs.clone();
        for (&number, id) in &journal.latest {
            if self.watching.contains(&number)
                || self.plans.contains_key(&number)
                || self.grace_started_unix.contains_key(&number)
                || self.current.contains(&number)
                || ids.contains_key(&number)
            {
                newest(ids.entry(number).or_default(), id);
            }
        }
        let mut outcomes = HashMap::new();
        for (&number, id) in &ids {
            if self.outcome(number) == Some(&Outcome::Passed) {
                continue;
            }
            let id = journal.last(id)?;
            if self.run_id(number) != Some(id) {
                self.runs.insert(number, id.to_owned());
                self.finished.remove(&number);
                if !self.current.contains(&number) {
                    self.current.push(number);
                }
            }
            if self.outcome(number).is_none() {
                self.refused.remove(&number);
                self.grace_started_unix.remove(&number);
                let outcome = match outcomes.get(id) {
                    Some(outcome) => outcome,
                    None => outcomes.entry(id).or_insert(journal.outcome(profile, id)?),
                };
                if let Some(outcome) = outcome {
                    self.finish(number, outcome.clone())?;
                }
            }
        }
        Ok(())
    }
}
