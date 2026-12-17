//! What Proofkin's own plans say of what a status question asks about (see
//! [`super::StatusQuestion`]): the plan runs going on now, then the runs it saved, newest
//! first, and the plans its handlers started for an issue or a work item (see
//! [`crate::inbox::actions::follows::Through`]). It reads them from this agent's own files:
//! no host is asked, and no model.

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
/// The most steps an answer lists of one plan.
const MAX_STEPS: usize = 8;

/// A plan run, as this agent knows it: going on now, or saved once it ended.
pub(super) struct Seen {
    /// Its number in the web UI, when it has one.
    number: Option<u64>,
    run: String,
    going: bool,
    plan: Option<Plan>,
    tracked: Option<TrackedRun>,
    /// Its steps, in the plan's order, each with where it is, in words.
    steps: Vec<(String, &'static str)>,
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
                    Some(state) => said(state),
                    None if going.running.contains_key(id) => "is running",
                    None => "hasn't finished yet",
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
            .map(|step| (step.step.id.clone(), said(&step.state)))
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

/// Where a step is, in words, as `state` says.
fn said(state: &StepState) -> &'static str {
    match state {
        StepState::Waiting | StepState::WaitingForPeer { .. } => "hasn't finished yet",
        StepState::Running { .. } => "is running",
        StepState::Done { .. } => "is done",
        StepState::Failed { .. } => "failed",
        StepState::Skipped { .. } => "was skipped",
        StepState::Cancelled { .. } => "was cancelled",
    }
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
    /// How an answer names it: "Proofkin's plan 12".
    fn named(&self) -> String {
        match self.number {
            Some(number) => format!("Proofkin's plan {number}"),
            None => format!("Proofkin's run `{}`", self.run),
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

    /// Where it is, in a sentence: "Proofkin's plan 12 is going on: step `fix` is done, and step
    /// `ship` is running."
    fn told(&self) -> String {
        let how = if self.going { "is going on" } else { "ended" };
        let mut steps: Vec<String> = self
            .steps
            .iter()
            .take(MAX_STEPS)
            .map(|(id, at)| format!("step `{id}` {at}"))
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
}

/// What `known` says of `what`: a sentence for each of the newest [`MAX_PLANS`] plans that work
/// on it, or that none here does.
pub(super) fn of(profile: &Profile, known: &[Seen], what: &Ref) -> String {
    let started = started_for(profile, what);
    let working: Vec<String> = known
        .iter()
        .filter(|seen| seen.works_on(what, &started))
        .take(MAX_PLANS)
        .map(Seen::told)
        .collect();
    if working.is_empty() {
        return "No plan of Proofkin's here works on it.".to_owned();
    }
    working.join(" ")
}

/// What `known` says of the plan `id` (its number, or its run's ID) of the repository `repo`
/// (`host/slug`): where it is; none when this agent has no such plan of that repository.
pub(super) fn named(profile: &Profile, known: &[Seen], id: &str, repo: &str) -> Option<String> {
    let number = id.trim_start_matches('#').parse::<u64>().ok();
    let seen = known.iter().find(|seen| {
        (number.is_some() && seen.number == number) || seen.run.eq_ignore_ascii_case(id)
    })?;
    let started = seen
        .number
        .is_some_and(|number| started_in(profile, repo).contains(&number));
    (seen.in_repo(repo) || started).then(|| seen.told())
}
