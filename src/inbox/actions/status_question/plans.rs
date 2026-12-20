//! What Proofkin's own plans say of what a status question asks about (see
//! [`super::StatusQuestion`]): the plan runs going on now, then the runs it saved, newest
//! first, and the plans its handlers started for an issue or a work item (see
//! [`crate::inbox::actions::follows::Through`]). It reads them from this agent's own files:
//! no host is asked, and no model.
//!
//! What it says goes two ways (see [`Said`]): the answer tells the work in plain words, naming
//! only what the asker can see, such as the pull requests it opened, and never Proofkin, a
//! plan's number, a run's ID, a step's ID or a peer; the owner's record of the run keeps those.

use std::collections::BTreeSet;

use crate::inbox::Ref;
use crate::inbox::actions::follows::{Follows, Thing};
use crate::plan::{NamedIssue, Plan, StepState, Track};
use crate::profile::Profile;
use crate::runs::RunRecord;
use crate::tracker::TrackedRun;

/// The most saved runs it reads, newest first.
const MAX_RUNS_READ: usize = 50;
/// The most plans an answer tells of for one thing.
const MAX_PLANS: usize = 3;
/// The most steps the owner's record lists of one plan.
const MAX_STEPS: usize = 8;

/// What Proofkin's plans say of something (see the module's documentation).
pub(super) struct Said {
    /// For the answer, in plain words.
    pub(super) told: String,
    /// For the owner's record, a sentence for each plan, with its number, run and steps.
    pub(super) kept: Vec<String>,
}

/// Where a step is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Done,
    Running,
    Waiting,
    Failed,
    Skipped,
    Cancelled,
}

impl At {
    /// Each, in the order an answer counts them.
    const ALL: [Self; 6] = [
        Self::Done,
        Self::Running,
        Self::Waiting,
        Self::Failed,
        Self::Skipped,
        Self::Cancelled,
    ];

    /// Where a step that is as `state` says is.
    fn of(state: &StepState) -> Self {
        match state {
            StepState::Waiting | StepState::WaitingForPeer { .. } => Self::Waiting,
            StepState::Running { .. } => Self::Running,
            StepState::Done { .. } => Self::Done,
            StepState::Failed { .. } => Self::Failed,
            StepState::Skipped { .. } => Self::Skipped,
            StepState::Cancelled { .. } => Self::Cancelled,
        }
    }

    /// Where `n` steps are, in words: "is done", "are running".
    fn said(self, n: usize) -> &'static str {
        let one = n == 1;
        match self {
            Self::Done if one => "is done",
            Self::Done => "are done",
            Self::Running if one => "is running",
            Self::Running => "are running",
            Self::Waiting if one => "hasn't started",
            Self::Waiting => "haven't started",
            Self::Failed => "failed",
            Self::Skipped if one => "was skipped",
            Self::Skipped => "were skipped",
            Self::Cancelled if one => "was cancelled",
            Self::Cancelled => "were cancelled",
        }
    }
}

/// A plan run, as this agent knows it: going on now, or saved once it ended.
pub(super) struct Seen {
    /// Its number in the web UI, when it has one.
    number: Option<u64>,
    run: String,
    going: bool,
    plan: Option<Plan>,
    tracked: Option<TrackedRun>,
    /// Its steps, in the plan's order, each with where it is.
    steps: Vec<(String, At)>,
    /// The pull requests its steps opened, each by its repository (`host/slug`) and number.
    pulls: Vec<(String, u64)>,
}

/// The plan runs of `profile` (see the module's documentation): those going on, then at most
/// [`MAX_RUNS_READ`] saved ones, newest first, without one a later run resumes or a run going
/// on now carries on.
pub(super) fn known(profile: &Profile) -> Vec<Seen> {
    let mut seen: Vec<Seen> = crate::ui::plans_going(&profile.runs_in_progress_dir())
        .into_iter()
        .map(|going| {
            let plan = Plan::parse(&going.text).ok();
            let steps = plan.as_ref().map_or_else(Vec::new, |plan| {
                let at = |id: &str| match going.finished.get(id) {
                    Some(state) => At::of(state),
                    None if going.running.contains_key(id) => At::Running,
                    None => At::Waiting,
                };
                plan.steps
                    .iter()
                    .map(|step| (step.id.clone(), at(&step.id)))
                    .collect()
            });
            let mut pulls: Vec<(String, u64)> = going.finished.values().filter_map(pull).collect();
            pulls.extend(going.running.values().flatten().filter_map(pull_in));
            Seen {
                number: Some(going.plan),
                run: going.run_id,
                going: true,
                plan,
                tracked: going.tracked,
                steps,
                pulls,
            }
        })
        .collect();
    let dir = profile.runs_dir();
    let mut ids: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    ids.sort_unstable_by(|a, b| b.cmp(a));
    let mut resumed = BTreeSet::new();
    for id in ids.into_iter().take(MAX_RUNS_READ) {
        let Ok(record) = RunRecord::load(&dir, &id) else {
            continue;
        };
        let later = resumed.contains(&record.id)
            || seen.iter().any(|kept| {
                kept.run == record.id || (record.plan.is_some() && kept.number == record.plan)
            });
        resumed.extend(record.resumes.clone());
        if later {
            continue;
        }
        let steps = record
            .steps
            .iter()
            .map(|step| (step.step.id.clone(), At::of(&step.state)))
            .collect();
        let pulls = record
            .steps
            .iter()
            .filter_map(|step| pull(&step.state))
            .collect();
        seen.push(Seen {
            number: record.plan,
            plan: Plan::parse(&record.plan_text).ok(),
            run: record.id,
            going: false,
            tracked: record.tracked,
            steps,
            pulls,
        });
    }
    seen
}

/// The pull request a step that ended as `state` ended with, if any.
fn pull(state: &StepState) -> Option<(String, u64)> {
    match state {
        StepState::Done {
            pull: Some(pull), ..
        } => pull_in(&pull.link()),
        _ => None,
    }
}

/// `pull`, by its repository (`host/slug`) and number, when its URL is one.
fn pull_in(pull: &crate::pulls::retry::PullRef) -> Option<(String, u64)> {
    let (host, slug) = pull.repository()?;
    Some((format!("{host}/{slug}"), pull.number))
}

/// `repo` (`host/slug`) without its host.
fn slug_of(repo: &str) -> &str {
    repo.split_once('/').map_or(repo, |(_, slug)| slug)
}

/// The plans `profile`'s handlers started for `what` (see
/// [`crate::inbox::actions::follows::Through`]), by number.
fn started_for(profile: &Profile, what: &Ref) -> BTreeSet<u64> {
    let Ok(follows) = Follows::load(profile) else {
        return BTreeSet::new();
    };
    follows
        .follows
        .iter()
        .filter_map(|followed| {
            let through = followed.through.as_ref()?;
            let on = match (&followed.thing, what) {
                (Thing::Issue { repo, number }, Ref::Issue { .. }) => Ref::Issue {
                    repo: repo.clone(),
                    number: *number,
                }
                .same(what),
                (
                    Thing::WorkItem { repo, id },
                    Ref::WorkItem {
                        organization,
                        id: asked,
                    },
                ) => {
                    let of = repo.split('/').nth(1).unwrap_or_default();
                    id == asked
                        && organization
                            .as_ref()
                            .is_none_or(|org| org.eq_ignore_ascii_case(of))
                }
                (_, Ref::PullRequest { repo, number }) => {
                    through.pull == Some(*number) && through.repo.eq_ignore_ascii_case(repo)
                }
                _ => false,
            };
            on.then_some(through.plan)
        })
        .collect()
}

/// The plans `profile`'s handlers started that work in `repo` (`host/slug`), by number.
fn started_in(profile: &Profile, repo: &str) -> BTreeSet<u64> {
    let Ok(follows) = Follows::load(profile) else {
        return BTreeSet::new();
    };
    follows
        .follows
        .iter()
        .filter_map(|followed| followed.through.as_ref())
        .filter(|through| through.repo.eq_ignore_ascii_case(repo))
        .map(|through| through.plan)
        .collect()
}

impl Seen {
    /// How the owner's record names it: "plan 12 (run `20261201-090000-abcde`)".
    fn named(&self) -> String {
        match self.number {
            Some(number) => format!("plan {number} (run `{}`)", self.run),
            None => format!("run `{}`", self.run),
        }
    }

    /// Whether it is about the repository `repo` (`host/slug`): tracked there, or with a pull
    /// request there.
    fn in_repo(&self, repo: &str) -> bool {
        let slug = slug_of(repo);
        let issues = format!("https://{repo}/issues/").to_lowercase();
        let tracked = self.tracked.as_ref().is_some_and(|tracked| {
            tracked
                .repo
                .as_deref()
                .is_some_and(|there| there.eq_ignore_ascii_case(slug))
                || tracked
                    .issue
                    .iter()
                    .chain(tracked.steps.values())
                    .any(|issue| issue.url.to_lowercase().starts_with(&issues))
        });
        let tracker = self
            .plan
            .as_ref()
            .and_then(|plan| plan.tracker.as_deref())
            .is_some_and(|tracker| tracker.eq_ignore_ascii_case(slug));
        tracked
            || tracker
            || self
                .pulls
                .iter()
                .any(|(at, _)| at.eq_ignore_ascii_case(repo))
    }

    /// Whether it works on `what`: as its handler's plan (`started` has its number), as the
    /// issue or work item it tracks or a step's issue, or as a pull request it opened.
    fn works_on(&self, what: &Ref, started: &BTreeSet<u64>) -> bool {
        if self.number.is_some_and(|number| started.contains(&number)) {
            return true;
        }
        match what {
            Ref::Issue { repo, number } => {
                let url = format!("https://{repo}/issues/{number}");
                let tracked = self.tracked.as_ref().is_some_and(|tracked| {
                    tracked
                        .issue
                        .iter()
                        .chain(tracked.steps.values())
                        .any(|issue| issue.url.eq_ignore_ascii_case(&url))
                        || (tracked.continues == Some(*number) && self.in_repo(repo))
                });
                let named = |issue: &NamedIssue| {
                    issue.number() == *number
                        && match issue.repo() {
                            Some(there) => there.eq_ignore_ascii_case(slug_of(repo)),
                            None => self.in_repo(repo),
                        }
                };
                let planned = self.plan.as_ref().is_some_and(|plan| {
                    matches!(&plan.track, Some(Track::Issue(issue)) if named(issue))
                        || plan
                            .steps
                            .iter()
                            .filter_map(|s| s.issue.as_ref())
                            .any(named)
                });
                // On GitHub, an issue's number may be a pull request's.
                let pulled = self
                    .pulls
                    .iter()
                    .any(|(at, pull)| pull == number && at.eq_ignore_ascii_case(repo));
                tracked || planned || pulled
            }
            Ref::PullRequest { repo, number } => self
                .pulls
                .iter()
                .any(|(at, pull)| pull == number && at.eq_ignore_ascii_case(repo)),
            Ref::WorkItem { organization, id } => {
                let in_org = |project: &str| {
                    organization.as_ref().is_none_or(|org| {
                        let prefix = format!("ado:{}/", org.to_lowercase());
                        project.to_lowercase().starts_with(&prefix)
                    })
                };
                self.plan.as_ref().is_some_and(|plan| {
                    matches!(&plan.track, Some(Track::WorkItem(item))
                        if item.id == *id && in_org(&item.project))
                })
            }
            Ref::Repository { .. } => false,
        }
    }

    /// Where it is, for the owner's record: "plan 12 (run `…`) is going on: step `fix` is done,
    /// and step `ship` is running."
    fn kept(&self) -> String {
        let how = if self.going { "is going on" } else { "ended" };
        let mut steps: Vec<String> = self
            .steps
            .iter()
            .take(MAX_STEPS)
            .map(|(id, at)| format!("step `{id}` {}", at.said(1)))
            .collect();
        if self.steps.len() > MAX_STEPS {
            steps.push(format!("{} more steps", self.steps.len() - MAX_STEPS));
        }
        let named = self.named();
        match steps.as_slice() {
            [] => format!("{named} {how}."),
            [one] => format!("{named} {how}: {one}."),
            [rest @ .., last] => format!("{named} {how}: {}, and {last}.", rest.join(", ")),
        }
    }

    /// Where it is, for the answer, its subject `lead` ("Work on it"): "Work on it is under
    /// way: of its 2 steps, 1 is done and 1 is running." Then the pull requests it opened in
    /// `repo` (`host/slug`), but `asked`. It names no plan, run, step or peer.
    fn told(&self, lead: &str, repo: &str, asked: Option<&Ref>) -> String {
        let how = if self.going { "is under way" } else { "ended" };
        let total = self.steps.len();
        let counted: Vec<(At, usize)> = At::ALL
            .into_iter()
            .map(|at| (at, self.steps.iter().filter(|(_, is)| *is == at).count()))
            .filter(|(_, n)| *n > 0)
            .collect();
        let steps = match counted.as_slice() {
            [] => String::new(),
            [(at, _)] if total == 1 => format!(": its one step {}", at.said(1)),
            [(at, _)] if total == 2 => format!(": both its steps {}", at.said(2)),
            [(at, _)] => format!(": all {total} of its steps {}", at.said(total)),
            counts => {
                let parts: Vec<String> = counts
                    .iter()
                    .map(|(at, n)| format!("{n} {}", at.said(*n)))
                    .collect();
                let (last, rest) = parts.split_last().expect("two counts or more");
                format!(": of its {total} steps, {} and {last}", rest.join(", "))
            }
        };
        let mut told = format!("{lead} {how}{steps}.");
        let mut pulls: Vec<String> = Vec::new();
        for (at, number) in &self.pulls {
            let pull = format!("{repo}#{number}");
            let theirs = matches!(asked, Some(Ref::PullRequest { repo: was, number: n })
                if n == number && was.eq_ignore_ascii_case(at));
            if at.eq_ignore_ascii_case(repo) && !theirs && !pulls.contains(&pull) {
                pulls.push(pull);
            }
        }
        match pulls.as_slice() {
            [] => {}
            [one] => told.push_str(&format!(" It opened pull request {one}.")),
            [rest @ .., last] => told.push_str(&format!(
                " It opened pull requests {} and {last}.",
                rest.join(", ")
            )),
        }
        told
    }
}

/// What `known` says of `what`, asked about in the repository `repo` (`host/slug`): for each
/// of the newest [`MAX_PLANS`] plans that work on it, a sentence for the answer and one for the
/// owner's record; or that none here does.
pub(super) fn of(profile: &Profile, known: &[Seen], what: &Ref, repo: &str) -> Said {
    let started = started_for(profile, what);
    let working: Vec<&Seen> = known
        .iter()
        .filter(|seen| seen.works_on(what, &started))
        .take(MAX_PLANS)
        .collect();
    if working.is_empty() {
        return Said {
            told: "I know of no work on it.".to_owned(),
            kept: Vec::new(),
        };
    }
    let told: Vec<String> = working
        .iter()
        .enumerate()
        .map(|(i, seen)| {
            let lead = match (i, seen.going) {
                (0, _) => "Work on it",
                (_, true) => "Other work on it",
                (_, false) => "Earlier work on it",
            };
            seen.told(lead, repo, Some(what))
        })
        .collect();
    Said {
        told: told.join(" "),
        kept: working.iter().map(|seen| seen.kept()).collect(),
    }
}

/// What `known` says of the plan `id` (its number, or its run's ID) of the repository `repo`
/// (`host/slug`): where it is; none when this agent has no such plan of that repository.
pub(super) fn named(profile: &Profile, known: &[Seen], id: &str, repo: &str) -> Option<Said> {
    let number = id.trim_start_matches('#').parse::<u64>().ok();
    let seen = known.iter().find(|seen| {
        (number.is_some() && seen.number == number) || seen.run.eq_ignore_ascii_case(id)
    })?;
    let started = seen
        .number
        .is_some_and(|number| started_in(profile, repo).contains(&number));
    (seen.in_repo(repo) || started).then(|| Said {
        told: seen.told("It", repo, None),
        kept: vec![seen.kept()],
    })
}
