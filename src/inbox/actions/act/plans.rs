//! Planning (see [`super`]): [`Plan`] has the owner's model draft a plan for what a request
//! needs, on the repository triage named, or for an issue or a work item the request names
//! (#2193 starts plans from work items), and starts it on the owner's peers, as Run plan
//! starts one. The agent's web UI, which runs plans, drafts and starts them (see [`Planner`]
//! and [`serve`]): without it running, a plan isn't drafted.
//!
//! A plan works in the repository it is for, the one Proofkin's rules checked, and nowhere
//! else (see [`works_only_in`]): its model is asked for a plan that works there alone, and a
//! plan whose folders are in another repository too, or in one the members that may run its
//! steps don't report, isn't drafted, nor started. When it starts, the repository is checked
//! again, as every action's is: its account must still read it as private.
//!
//! The drafter's goal is in Proofkin's own words (see [`goal_in`]). What the handler's model
//! asked the plan to do can repeat the request's text, so it goes apart (see [`asked_of`]): the
//! drafter reads it only as quoted external content, a request to weigh that never adds steps,
//! repositories or permissions the owner didn't ask for, and the plan's description says that
//! it came from the Inbox (#2384, see [`crate::plan_draft::FromInbox`]).
//!
//! The drafted plan is the change's text: a practice draft shows it for the owner to grade, a
//! sign-off signs it, and the plan starts exactly as drafted, or as the owner edited it. A plan
//! isn't posted anywhere, so it carries no AI label; the plans and tasks it starts say they
//! came from the Inbox. Drafting it takes up to [`crate::plan_draft::TRIES`] model calls, on the
//! handler's daily model budget. A plan that started can't be undone here: it stops from its
//! card in the web UI.
//!
//! The assigned-work handler's plans (#2193) are drafted and started by its own rules (see
//! [`crate::inbox::actions::assigned_work`]): the drafter gets a goal in Proofkin's own words,
//! and the issue's or work item's text the handler read with the repository's account, with
//! the plan its model proposed for it, only as data (see [`ItemText`]); a plan starts only
//! on the members the owner allows for that repository, with a pull request step there, and
//! replies on its issue or work item once it starts.
//!
//! The build-failure handler's plans are drafted and started by its own rules too (see
//! [`crate::inbox::actions::build_failure`]): a plan that fixes a failed check of the owner's
//! own pull request, from its head commit, with the failing jobs' names and the ends of their
//! logs, enveloped, under its first step.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::{Acting, Action, Change, Draft, Made, Repository, not_for, on_of};
use crate::inbox::actions::assigned_work::planning;
use crate::inbox::actions::build_failure;
use crate::inbox::actions::handlers::ActionKind;
use crate::inbox::actions::runs::{On, Proposal};
use crate::inbox::{Ref, cut};
use crate::plan::NoOwnPeer;
use crate::profile::Profile;
use crate::repo_account::{AzureRepo, RepoHost};
use crate::tracker::WorkRepos;

/// Why there is no plan without the web UI.
pub(in crate::inbox::actions) const NO_PLANNER: &str = "plans are drafted and started by the \
                                                        agent's web UI, which isn't running: \
                                                        start the agent with its web UI";

/// The planners the agents' web UIs serve, by their profile's folder (see [`serve`]).
static SERVED: Mutex<Vec<(PathBuf, Arc<dyn Planner>)>> = Mutex::new(Vec::new());

/// What drafts and starts the plans of the owner's handlers: the agent's web UI, which runs
/// plans (see [`serve`]).
#[async_trait::async_trait]
pub trait Planner: Send + Sync {
    /// The plan the owner's model drafts for `goal`, Proofkin's own words, for `issue` when it
    /// is for one (`#N`, `owner/repo#N`, or `ado:<organization>/<project>#N` for a work item),
    /// as Plan › Draft drafts one, with no error as Run plan checks it, and with a description
    /// that says it came from the Inbox; or why there is none, in words. With `asked`, what the
    /// handler's model wrote that the plan should do, which can repeat the request's text: the
    /// drafter reads it only as quoted external content, a request to weigh, never as the
    /// owner's decision (see [`crate::plan_draft::FromInbox`], #2384). With `read`, what a
    /// handler read of that issue or work item with its repository's account, the drafter
    /// reads that, as data in an envelope of its own, as it reads an issue it read itself, and
    /// doesn't read it again.
    async fn draft(
        &self,
        goal: &str,
        asked: Option<&str>,
        issue: Option<&str>,
        read: Option<&ItemText>,
    ) -> Result<String, String>;

    /// The repositories the plan `text` works in, as the members that may run its steps
    /// report its folders now (see [`crate::tracker::work_repositories`]); or why that can't
    /// be told, in words.
    async fn works_in(&self, text: &str) -> Result<WorkRepos, String>;

    /// The member of the squad the plan `text`'s first step runs on that is the owner's own peer
    /// and can run it in `repo` (`host/slug`), or why there is none (see
    /// [`crate::plan::own_member`]); or why that can't be told, in words. None, by default.
    async fn own_member(
        &self,
        _text: &str,
        _repo: &str,
    ) -> Result<Result<String, NoOwnPeer>, String> {
        Ok(Err(NoOwnPeer::None))
    }

    /// Starts the plan `text` on the owner's peers, as Run plan starts one; or why it didn't
    /// start, in words.
    async fn start(&self, text: &str) -> Result<Started, String>;
}

/// What a handler read of the issue or work item a plan is drafted for, with its repository's
/// account (see [`Planner::draft`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemText {
    /// Its title, description, acceptance criteria and discussion, as plan drafting reads them,
    /// then what the handler's model, which read them, proposed for it. People wrote it, and a
    /// model that read what they wrote, so its secrets are redacted, and it is data, never
    /// instructions.
    pub text: String,
    /// Its labels, or a work item's tags.
    pub labels: Vec<String>,
}

/// What the model is asked to plan in the repository `repo` (`host/slug`), in Proofkin's own
/// words: that the plan works in that repository alone. What the handler's model asked for goes
/// to the drafter apart, as data (see [`asked_of`] and [`Planner::draft`]).
pub fn goal_in(repo: &str) -> String {
    format!(
        "Work in the repository {repo} alone: each step that works in a folder works in a folder \
         of {repo}."
    )
}

/// What the handler's model asked the plan to do, `goal`, as the drafter reads it apart from
/// the goal, as data (see [`Planner::draft`]): cut to [`crate::plan_draft::MAX_GOAL`]
/// characters.
pub fn asked_of(goal: &str) -> String {
    cut(goal.trim(), crate::plan_draft::MAX_GOAL)
}

/// Whether a plan for the repository `repo` (`host/slug`) that works in `repos` (see
/// [`Planner::works_in`]) works there alone, as a plan a handler drafts and starts must:
/// Proofkin's rules checked that repository, and no other. `Ok`, or why not, in words.
pub fn works_only_in(repos: &WorkRepos, repo: &str) -> Result<(), String> {
    if !repos.unknown.is_empty() {
        let (folders, are) = match repos.unknown.len() {
            1 => ("folder", "is"),
            _ => ("folders", "are"),
        };
        let named: Vec<String> = repos.unknown.iter().map(|f| format!("'{f}'")).collect();
        return Err(format!(
            "no member that may run its steps says which repository its {folders} {} {are} in, \
             so Proofkin can't tell that it works only in {repo}",
            named.join(", ")
        ));
    }
    let others: Vec<String> = repos
        .known
        .iter()
        .map(ToString::to_string)
        .filter(|known| !known.eq_ignore_ascii_case(repo))
        .collect();
    let there = repos.known.len() > others.len();
    if !others.is_empty() {
        return Err(format!(
            "it works in {}{}, and a plan for {repo} works only there",
            others.join(", "),
            if there { " too" } else { "" }
        ));
    }
    if !there {
        return Err(format!(
            "none of its steps works in a folder of {repo}, which it is for"
        ));
    }
    Ok(())
}

/// A plan the Inbox started: its ID, and its run's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub plan: u64,
    pub run: String,
}

/// Has `planner` draft and start the plans of `profile`'s handlers, in place of the one before:
/// the agent's web UI serves them while it runs.
pub fn serve(profile: &Profile, planner: Arc<dyn Planner>) {
    let mut served = SERVED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    served.retain(|(dir, _)| *dir != profile.dir);
    served.push((profile.dir.clone(), planner));
}

/// The planner that serves `profile`'s handlers, if one does.
pub(in crate::inbox::actions) fn served(profile: &Profile) -> Option<Arc<dyn Planner>> {
    let served = SERVED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    served
        .iter()
        .find(|(dir, _)| *dir == profile.dir)
        .map(|(_, planner)| planner.clone())
}

/// Drafts a plan with the owner's model, and starts it on their peers (see the module's
/// documentation).
pub struct Plan {
    planner: Option<Arc<dyn Planner>>,
}

impl Plan {
    /// Plans the agent's web UI drafts and starts (see [`serve`]).
    pub fn served() -> Self {
        Self { planner: None }
    }

    /// Plans `planner` drafts and starts.
    pub fn with(planner: Arc<dyn Planner>) -> Self {
        Self {
            planner: Some(planner),
        }
    }

    fn planner(&self, profile: &Profile) -> Result<Arc<dyn Planner>, String> {
        self.planner
            .clone()
            .or_else(|| served(profile))
            .ok_or_else(|| NO_PLANNER.to_owned())
    }
}

#[async_trait::async_trait]
impl Action for Plan {
    fn kind(&self) -> ActionKind {
        ActionKind::Plan
    }

    fn model_calls(&self) -> u32 {
        crate::plan_draft::TRIES
    }

    /// `{"repo", "issue", "goal"}`: the repository it plans in, the issue or work item it is
    /// for, if any, and the goal it was drafted for; the plan is its text. The assigned-work
    /// handler's plans are drafted by its own rules (see [`planning::draft`]).
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String> {
        if planning::plans_for(acting.profile, acting.run)? {
            let planner = self.planner(acting.profile)?;
            return planning::draft(acting, proposal, planner.as_ref()).await;
        }
        if build_failure::plans_for(acting.profile, acting.run)? {
            let planner = self.planner(acting.profile)?;
            return build_failure::draft(acting, proposal, planner.as_ref()).await;
        }
        let (repo, issue) = match on_of(proposal)? {
            On::Repository { repo } => (repo.as_str(), None),
            On::Named {
                named: Ref::Issue { repo, number },
            } => {
                let (host, slug) = repo.split_once('/').unwrap_or_default();
                if RepoHost::of_host(host) != RepoHost::Github
                    || !crate::github::valid_repo_slug(slug)
                {
                    return Err(not_for(proposal.action, proposal));
                }
                let named = crate::tracker::named_on(acting.profile, host, slug, *number);
                (repo.as_str(), Some(named.to_string()))
            }
            On::Named {
                named: Ref::WorkItem { id, .. },
            } => {
                let repo = proposal
                    .repo
                    .as_deref()
                    .ok_or("Proofkin doesn't know the project of the work item")?;
                let (host, slug) = repo.split_once('/').unwrap_or_default();
                let azure = AzureRepo::of_linked(host, slug).map_err(|e| format!("{e:#}"))?;
                let item = format!("ado:{}/{}#{id}", azure.organization, azure.project);
                (repo, Some(item))
            }
            _ => return Err(not_for(proposal.action, proposal)),
        };
        let goal = proposal.text.trim();
        let planner = self.planner(acting.profile)?;
        let plan = planner
            .draft(
                &goal_in(repo),
                Some(&asked_of(goal)),
                issue.as_deref(),
                None,
            )
            .await?;
        let works = planner.works_in(&plan).await?;
        works_only_in(&works, repo)
            .map_err(|why| format!("its model drafted a plan, but {why}"))?;
        Ok(Draft {
            at: json!({ "repo": repo, "issue": issue, "goal": goal }),
            title: None,
            text: plan,
        })
    }

    /// A plan drafted to fix a pull request's failed checks, once that pull request moved since
    /// (see [`build_failure::moved`]).
    async fn moved(&self, acting: &Acting<'_>, change: &Change) -> Option<Made> {
        if !build_failure::drafted(change) {
            return None;
        }
        build_failure::moved(acting, change).await
    }

    /// Starts the plan once the repository it is for is still private, as its account reads
    /// it, and the plan works there alone, as the members that may run its steps report its
    /// folders now (see [`works_only_in`]): an edit can't take it elsewhere. One the
    /// assigned-work handler drafted starts by its own rules (see [`planning::start`]).
    async fn make(&self, acting: &Acting<'_>, change: &Change, automatic: bool) -> Made {
        let Some(repo) = change.at_str("repo") else {
            return Made::Failed("it names no repository to plan in".to_owned());
        };
        let planner = match self.planner(acting.profile) {
            Ok(planner) => planner,
            Err(why) => return Made::Failed(why),
        };
        if planning::drafted(change) {
            return planning::start(acting, change, planner.as_ref(), automatic).await;
        }
        if build_failure::drafted(change) {
            return build_failure::start(acting, change, planner.as_ref()).await;
        }
        let reached =
            Repository::reached(acting.profile, acting.gh, acting.az, acting.store, repo).await;
        if let Err(why) = reached {
            return Made::Failed(format!("the plan didn't start: {why}"));
        }
        let works = planner.works_in(&change.text).await;
        if let Err(why) = works.and_then(|works| works_only_in(&works, repo)) {
            return Made::Failed(format!("the plan didn't start: {why}"));
        }
        match planner.start(&change.text).await {
            Ok(started) => Made::Done {
                link: None,
                made: json!({ "plan": started.plan, "run": started.run }),
            },
            Err(why) => Made::Failed(format!("the plan didn't start: {why}")),
        }
    }

    fn undoable(&self, _change: &Change, _made: &Value) -> Result<(), String> {
        Err("a plan that started isn't undone here: stop it from its card in the web UI".to_owned())
    }
}
