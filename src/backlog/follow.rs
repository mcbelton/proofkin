//! Follow work by run ID, and replacement or combined plans by their issue identities.

use std::collections::HashSet;
use std::sync::Arc;

use super::*;
use crate::agent::PeerInfo;
use crate::plan::waits::run_problem;
use crate::plan::{NamedIssue, Plan, SquadStore, Step};
use crate::runs::{RunRecord, index::RunIndex};
use crate::tracker::{SavedIssue, TrackedRun};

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

    /// The issues `plan` names, each where its run takes it to be.
    fn issues(&self, profile: &Profile, plan: &Plan) -> Vec<Issue> {
        crate::tracker::issues_of_plan(profile, plan, &self.peers, &self.squads)
            .into_iter()
            .map(|issue| Issue {
                host: Some(issue.repo.host),
                repo: issue.repo.slug,
                number: issue.number,
            })
            .collect()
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
        live.issues(profile, &plan)
            .into_iter()
            .filter(|issue| issue.is_in(&config.host, &config.repo, None))
            .map(|issue| issue.number)
            .filter(|n| *n != number && board.contains_key(n))
            .collect()
    }

    /// Why the plan can't start for item `number`: its run would take the item's bare number
    /// as another repository's issue, as its project may have it even when the plan names its
    /// tracker.
    pub(super) fn misdirected(
        &self,
        profile: &Profile,
        config: &TrackerConfig,
        number: u64,
        live: &Live,
    ) -> Option<String> {
        let plan = Plan::parse(&self.text).ok()?;
        if plan.project.is_none() && plan.tracking_repo().is_some() {
            return None;
        }
        let bare = |issue: &NamedIssue| issue.repo().is_none() && issue.number() == number;
        let own = plan.run_issue().is_some_and(bare);
        let named = |step: &&Step| step.issue.as_ref().is_some_and(bare);
        if !own && !plan.steps.iter().any(|step| named(&step)) {
            return None;
        }
        let repos = crate::tracker::work_repositories(profile, &plan, &live.peers, &live.squads);
        let run = crate::tracker::run_tracker(profile, &plan, &repos).ok()??;
        let steps = plan.steps.iter().filter(named);
        let means = own
            .then(|| run.clone())
            .into_iter()
            .chain(steps.filter_map(|step| repos.issues.step(step, &run)))
            .find(|repo| {
                !repo.host.eq_ignore_ascii_case(&config.host)
                    || !repo.slug.eq_ignore_ascii_case(&config.repo)
            })?;
        if !run.host.eq_ignore_ascii_case(&config.host) {
            // A run's issues are all on its tracker's host, so it needs a tracker there too.
            return Some(format!(
                "#{number} in the plan means {means}#{number}; add tracker: {}/{}",
                config.host, config.repo
            ));
        }
        let elsewhere = !means.host.eq_ignore_ascii_case(&config.host);
        let (meant, item) = if elsewhere {
            let item = format!("{}/{}", config.host, config.repo);
            (means.to_string(), item)
        } else {
            (means.slug, config.repo.clone())
        };
        Some(format!(
            "#{number} in the plan means {meant}#{number}; write {item}#{number}"
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Saved {
    finished_unix: u64,
    issues: Vec<Issue>,
    /// The plan of a run that doesn't say where an issue it names is: that takes the profile,
    /// with its projects, and the boss's peers and squads.
    unresolved: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Issue {
    /// None when it isn't known: the profile's own.
    host: Option<String>,
    repo: String,
    number: u64,
}

impl Issue {
    /// Whether it is in `repo` on `host`, when one whose host isn't known is on `own`.
    fn is_in(&self, host: &str, repo: &str, own: Option<&String>) -> bool {
        let on = self.host.as_ref().or(own);
        self.repo.eq_ignore_ascii_case(repo) && on.is_none_or(|on| on.eq_ignore_ascii_case(host))
    }
}

impl From<SavedIssue> for Issue {
    fn from((host, repo, number): SavedIssue) -> Self {
        Self { host, repo, number }
    }
}

impl Saved {
    pub(crate) fn of(record: &RunRecord) -> Self {
        let issues = match Plan::parse(&record.plan_text) {
            Ok(plan) => saved_issues(&plan, record.tracked.as_ref()),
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
/// the issues a tracked run filed for its steps (see [`crate::tracker::saved_issues`]).
fn saved_issues(plan: &Plan, tracked: Option<&TrackedRun>) -> Option<Vec<Issue>> {
    let saved = crate::tracker::saved_issues(plan, tracked)?;
    Some(saved.into_iter().map(Issue::from).collect())
}

fn live_issues(
    profile: &Profile,
    plan: &Plan,
    tracked: Option<&TrackedRun>,
    live: &Live,
) -> Vec<Issue> {
    saved_issues(plan, tracked).unwrap_or_else(|| live.issues(profile, plan))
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
                if issue.is_in(host, repo, default_host.as_ref()) {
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
