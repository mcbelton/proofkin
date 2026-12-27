//! Follow work by run ID, and replacement or combined plans by their issue identities.

use std::collections::HashSet;
use std::sync::Arc;

use super::*;
use crate::agent::PeerInfo;
use crate::plan::waits::run_problem;
use crate::plan::{Plan, SquadStore};
use crate::runs::{RunRecord, index::RunIndex};
use crate::tracker::TrackedRun;

/// The boss as a pass sees it: its running plans, and who may run a plan's steps, which
/// decides the repository a bare issue number is of.
#[derive(Default)]
pub(crate) struct Live {
    pub(crate) running: Vec<Running>,
    /// The plan each running run was started from, by run ID.
    pub(crate) written: HashMap<String, Arc<Plan>>,
    pub(crate) peers: Vec<PeerInfo>,
    pub(crate) squads: SquadStore,
}

impl Live {
    pub(super) fn of(running: &[Running]) -> Self {
        Self {
            running: running.to_vec(),
            ..Self::default()
        }
    }

    fn issues(&self, profile: &Profile, plan: &Plan) -> Vec<(String, u64)> {
        crate::fix_main::live_issues(profile, plan, &self.peers, &self.squads)
    }
}

impl ReadyPlan {
    pub(super) fn folded(
        &self,
        profile: &Profile,
        config: &TrackerConfig,
        number: u64,
        board: &HashMap<u64, &Item>,
        live: &Live,
    ) -> Vec<u64> {
        // The runner reports a plan it can't parse; don't infer any other work from it.
        let Ok(plan) = Plan::parse(&self.text) else {
            return Vec::new();
        };
        if !plan.names_issues()
            || plan
                .tracking_host()
                .is_some_and(|h| !h.eq_ignore_ascii_case(&config.host))
        {
            return Vec::new();
        }
        live.issues(profile, &plan)
            .into_iter()
            .filter_map(|(repo, n)| {
                (n != number && repo.eq_ignore_ascii_case(&config.repo) && board.contains_key(&n))
                    .then_some(n)
            })
            .collect()
    }

    /// Why the plan can't start for item `number`: its run would take the item's bare number
    /// as another repository's issue.
    pub(super) fn misdirected(
        &self,
        profile: &Profile,
        config: &TrackerConfig,
        number: u64,
        live: &Live,
    ) -> Option<String> {
        let plan = Plan::parse(&self.text).ok()?;
        if plan.tracking_repo().is_some() || !bare(&plan).any(|n| n == number) {
            return None;
        }
        let repos = crate::tracker::work_repositories(profile, &plan, &live.peers, &live.squads);
        let run = crate::tracker::run_tracker(profile, &plan, &repos).ok()??;
        if !run.host.eq_ignore_ascii_case(&config.host) {
            // `owner/repo#N` in a plan is on its run's host too, so only its tracker can say.
            return Some(format!(
                "#{number} in the plan means {run}#{number}; add tracker: {}/{}",
                config.host, config.repo
            ));
        }
        (!run.slug.eq_ignore_ascii_case(&config.repo)).then(|| {
            format!(
                "#{number} in the plan means {}#{number}; write {}#{number}",
                run.slug, config.repo
            )
        })
    }
}

/// The issues a plan names by number alone.
fn bare(plan: &Plan) -> impl Iterator<Item = u64> {
    let steps = plan.steps.iter().filter_map(|step| step.issue.as_ref());
    plan.run_issue()
        .into_iter()
        .chain(steps)
        .filter(|issue| issue.repo().is_none())
        .map(|issue| issue.number())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Saved {
    finished_unix: u64,
    issues: Vec<Issue>,
    /// The plan of an untracked run whose bare numbers need the boss's peers and squads.
    unresolved: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Issue {
    host: Option<String>,
    repo: String,
    number: u64,
}

impl Saved {
    pub(crate) fn of(record: &RunRecord) -> Self {
        let issues = match Plan::parse(&record.plan_text) {
            Ok(plan) => issues(&plan, record.tracked.as_ref()),
            Err(_) => Some(Vec::new()),
        };
        Self {
            finished_unix: record.finished_unix,
            unresolved: issues.is_none().then(|| record.plan_text.clone()),
            issues: issues.unwrap_or_default(),
        }
    }
}

/// The issues the plan names: never mentions in step text, `wait:` lines or PR numbers, nor
/// the issues a tracked run filed for its steps. None if what is saved of the run doesn't say
/// which repository its bare numbers are of.
fn issues(plan: &Plan, tracked: Option<&TrackedRun>) -> Option<Vec<Issue>> {
    if tracked.is_some_and(TrackedRun::in_boards) {
        return Some(Vec::new());
    }
    let location = tracked.and_then(|t| {
        let mut filed = t.issue.iter().chain(t.steps.values());
        filed.find_map(|issue| issue.location())
    });
    let default = plan
        .tracking_repo()
        .or_else(|| tracked?.repo.as_deref())
        .or(location.map(|(_, repo)| repo));
    if default.is_none() && bare(plan).next().is_some() {
        return None;
    }
    let host = plan.tracking_host().or(location.map(|(host, _)| host));
    Some(on(host, crate::fix_main::plan_issues(plan, default)))
}

fn on(host: Option<&str>, issues: Vec<(String, u64)>) -> Vec<Issue> {
    let issue = |(repo, number)| Issue {
        host: host.map(str::to_owned),
        repo,
        number,
    };
    issues.into_iter().map(issue).collect()
}

fn live_issues(
    profile: &Profile,
    plan: &Plan,
    tracked: Option<&TrackedRun>,
    live: &Live,
) -> Vec<Issue> {
    issues(plan, tracked).unwrap_or_else(|| on(plan.tracking_host(), live.issues(profile, plan)))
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
    pub(super) fn read(profile: &Profile, key: &str, since: u64, live: &Live) -> Result<Self> {
        let (host, repo) = key.split_once('/').context("invalid backlog repository")?;
        let default_host = profile.github_host();
        let mut journal = Self::default();
        let mut link = |id: &str, parent: &Option<String>| {
            if let Some(parent) = parent {
                newest(journal.resumes.entry(parent.clone()).or_default(), id);
            }
        };
        for plan in &live.running {
            journal.live.insert(plan.run.clone());
            link(&plan.run, &plan.resumes);
        }
        let mut add = |id: &str, issues: &[Issue]| {
            for issue in issues {
                if issue.repo.eq_ignore_ascii_case(repo)
                    && issue
                        .host
                        .as_ref()
                        .or(default_host.as_ref())
                        .is_none_or(|h| h.eq_ignore_ascii_case(host))
                {
                    newest(journal.latest.entry(issue.number).or_default(), id);
                }
            }
        };
        // Read checkpoints before the index: a finishing plan moves from one to the other.
        let mut checkpoints = HashSet::new();
        for going in crate::ui::plans_going(&profile.runs_in_progress_dir()) {
            journal.live.insert(going.run_id.clone());
            link(&going.run_id, &going.resumes);
            if let Ok(plan) = Plan::parse(&going.text) {
                let named = live_issues(profile, &plan, going.tracked.as_ref(), live);
                add(&going.run_id, &named);
            }
            checkpoints.insert(going.run_id);
        }
        for (id, plan) in &live.written {
            if !checkpoints.contains(id) {
                add(id, &live_issues(profile, plan, None, live));
            }
        }
        let (_, records) = RunIndex::open(&profile.runs_dir()).kept();
        for (id, record) in records {
            if id != record.summary.id {
                continue;
            }
            link(&id, &record.summary.resumes);
            if record.backlog.finished_unix >= since {
                add(&id, &record.backlog.issues);
                if let Some(Ok(plan)) = record.backlog.unresolved.as_deref().map(Plan::parse) {
                    add(&id, &live_issues(profile, &plan, None, live));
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
                || self.settings.next.contains(&number)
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
