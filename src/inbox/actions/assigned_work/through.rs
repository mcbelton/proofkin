//! The assigned-work handler's follow-through (#2193, see [`super`]), on the follows' time-bound
//! loops (see [`crate::inbox::actions::follows`]): each plan it started for an issue or a work
//! item is followed until its pull request merges, by the handler's follow.
//!
//! - **It starts with the plan** ([`start`]): once a plan of the handler's starts, signed off or
//!   on its own, a follow of the issue or work item it is for starts too, with that plan's run
//!   (see [`Through`]), when the handler has a follow. Its bounds are the handler's follow's:
//!   until its pull request is merged (approved, or closed, or its issue or work item is
//!   resolved, or a condition of the owner's own, which its model checks), looking every so
//!   often, for so many hours and reports at most. The built-in gives it one: until its pull
//!   request is merged, every 30 minutes, for 7 days and 10 reports at most (see [`FOLLOW`]).
//!   It doesn't follow a request on its triage, as other handlers do: it follows its own plan,
//!   so that a new triage of its request doesn't stop it, nor its request handed over to the
//!   owner by another follow-through (of another plan for another issue its request names),
//!   nor its request leaving the Inbox, as the retention period removes it. While it follows,
//!   no other plan is drafted or started for that issue or work item, even when its request is
//!   triaged again (see [`planned_already`]): one plan at a time, until the follow ends or the
//!   owner stops it.
//! - **Each look** reads, with the repositories' accounts, the issue's or work item's state, and
//!   the plan's pull request once it is open: the one whose description names the plan's run,
//!   as a pull request step's does (see [`crate::inbox::actions::follows`]). Each look counts
//!   on the handler's daily budget of looks.
//! - **It reports progress on the issue or work item** ([`progress`]), in Proofkin's own words,
//!   never a model's nor what it read: its pull request opened and was approved, each a run of
//!   the handler of its own, with no model, whose comment goes by the handler's comment policy
//!   in the repository whose work it is, where its plan works, with the AI label, as every
//!   change it makes. Each report counts as one of its runs. Once its pull request merged, it
//!   says so and is done.
//! - **It gives up with a note** on the issue or work item: past its time bound, at progress
//!   once it reported its most, or when its pull request is closed without being merged, it
//!   says the owner takes over, by the same policy, and hands the request over to them, while
//!   it is still in the Inbox.
//! - **Restarts**: it is kept with the other follows, with its plan's pull request once found,
//!   what it last saw and reported, its next look and its deadline, so that it goes on after a
//!   restart within its time bound, and hands over at its first look after one past it.

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use super::planning;
use crate::inbox::Ref;
use crate::inbox::actions::act::Change;
use crate::inbox::actions::follows::{self, Follows, Seen, Thing, Through};
use crate::inbox::actions::handlers::{Follow, Handlers, Until};
use crate::inbox::actions::runs::{On, Proposal, Run};
use crate::profile::Profile;
use crate::repo_account::{AzureRepo, RepoHost};

/// The follow a handler made from the built-in has until the owner changes it: until its pull
/// request is merged, looking every 30 minutes, for 7 days and 10 reports at most. 7 days, not
/// the 5 #2193 describes, is as long as one of the plan's steps may run (a step's `timeout=` is
/// at most 7 days), so that the follow-through doesn't give up on a plan still within its time.
pub const FOLLOW: Follow = Follow {
    until: Until::PullRequestMerged,
    every_mins: 30,
    for_hours: 7 * 24,
    max_runs: 10,
};

/// Starts following through on the plan `change` started for `run`'s handler at `now`, which
/// made `made` (`{"plan", "run"}`, see [`planning::start`]): on the issue or work item its reply
/// names, and the pull request the plan opens in the repository it works in, when the handler
/// still has a follow (see the module's documentation). Returns the follow's ID when it started
/// one.
pub(in crate::inbox::actions) fn start(
    profile: &Profile,
    run: &Run,
    change: &Change,
    made: &Value,
    now: u64,
) -> Result<Option<String>> {
    if !planning::drafted(change) {
        return Ok(None);
    }
    let handlers = Handlers::load(profile)?;
    let Some(handler) = handlers.get(&run.handler) else {
        return Ok(None);
    };
    let repo = change.at["repo"]
        .as_str()
        .context("the plan names no repository it works in")?;
    let plan = made["plan"]
        .as_u64()
        .context("the agent didn't say which plan started")?;
    let started = made["run"]
        .as_str()
        .context("the agent didn't say which run the plan started as")?;
    ensure!(
        crate::profile::validate_name(started).is_ok(),
        "the plan's run {started:?} isn't a run's name"
    );
    let thing = followed(change)?;
    let through = Through {
        repo: repo.to_owned(),
        plan,
        run: started.to_owned(),
        pull: None,
    };
    follows::start_through(profile, handler, &run.request, thing, through, now)
}

/// The issue or work item the plan `change` drafted is for (see [`planning::draft`]), as its
/// follow-through follows it: where the plan's reply goes.
pub(in crate::inbox::actions) fn followed(change: &Change) -> Result<Thing> {
    let reply = &change.at["reply"];
    let repo = reply["repo"]
        .as_str()
        .context("the plan names no issue or work item it is for")?
        .to_owned();
    match (reply["issue"].as_u64(), reply["work_item"].as_u64()) {
        (Some(number), _) => Ok(Thing::Issue { repo, number }),
        (None, Some(id)) => Ok(Thing::WorkItem { repo, id }),
        (None, None) => anyhow::bail!("the plan names no issue or work item it is for"),
    }
}

/// Why no plan of the assigned-work handler is for `thing`, an issue or a work item, now, if
/// none is: Proofkin follows a plan started for it through still (a follow of `profile`'s, see
/// [`start`]). An issue or a work item has one plan at a time: once that follow ends, or the
/// owner stops it, a plan may be drafted and started for it again.
pub(in crate::inbox::actions) fn planned_already(
    profile: &Profile,
    thing: &Thing,
) -> Result<Option<String>> {
    let follows = Follows::load(profile)?;
    let same = |followed: &Thing| match (followed, thing) {
        (
            Thing::Issue { repo, number },
            Thing::Issue {
                repo: other,
                number: n,
            },
        )
        | (Thing::WorkItem { repo, id: number }, Thing::WorkItem { repo: other, id: n }) => {
            repo.eq_ignore_ascii_case(other) && number == n
        }
        _ => false,
    };
    let planned = follows
        .following()
        .find(|follow| follow.through.is_some() && same(&follow.thing));
    Ok(planned.map(|follow| {
        format!(
            "a plan for it started already, and Proofkin follows it through (follow {}): stop \
             that follow to plan for it again",
            follow.id
        )
    }))
}

/// What a follow-through reports on its issue or work item, in Proofkin's own words, when a look
/// `seen` the plan's pull request of `through` move on from what it saw `before`: merged,
/// closed, approved, or open, whichever came of the newest; none when its pull request isn't
/// open yet, or nothing came. Each says where the pull request is.
pub(in crate::inbox::actions) fn progress(
    before: Option<&Seen>,
    seen: &Seen,
    through: &Through,
) -> Option<String> {
    let link = pull_link(through)?;
    let was = |name: &str| before.and_then(|before| before.fact(name));
    let state = seen.fact("state");
    if state == Some("merged") && was("state") != Some("merged") {
        return Some(format!("The pull request for this was merged: {link}"));
    }
    if state == Some("closed") && was("state") != Some("closed") {
        return Some(format!("The pull request for this was closed: {link}"));
    }
    if state != Some("open") {
        return None;
    }
    if seen.fact("approved") == Some("yes") && was("approved") != Some("yes") {
        return Some(format!("The pull request for this was approved: {link}"));
    }
    if was("pull request").is_none() {
        return Some(format!("The pull request for this is open: {link}"));
    }
    None
}

/// The web link of the plan's pull request of `through`, once found: on GitHub, or on Azure
/// Repos.
fn pull_link(through: &Through) -> Option<String> {
    let number = through.pull?;
    let (host, slug) = through.repo.split_once('/')?;
    match RepoHost::of_host(host) {
        RepoHost::Github => Some(format!("https://{host}/{slug}/pull/{number}")),
        RepoHost::AzureRepos => AzureRepo::of_linked(host, slug)
            .ok()
            .map(|azure| azure.pull_request_url(number)),
    }
}

/// What a follow-through's look `seen` read of its issue or work item, as a follow of it reads
/// it: its facts without their `item ` prefix (see [`crate::inbox::actions::follows`]).
pub(in crate::inbox::actions) fn item_seen(seen: &Seen) -> Seen {
    let facts = seen
        .facts
        .iter()
        .filter_map(|(name, value)| Some((name.strip_prefix("item ")?.to_owned(), value.clone())))
        .collect();
    Seen { at: seen.at, facts }
}

/// The issue or work item `thing` as a proposal acts on it: in words, as the engine names it,
/// and the repository it is in (`host/slug`); none for what a follow-through doesn't follow.
/// Its follow-through's reports go by the policies of the repository its plan works in, whose
/// work it is (see [`Through::repo`]).
pub(in crate::inbox::actions) fn on_item(thing: &Thing) -> Option<(String, On, String)> {
    let named = match thing {
        Thing::Issue { repo, number } => Ref::Issue {
            repo: repo.clone(),
            number: *number,
        },
        Thing::WorkItem { repo, id } => {
            let (host, slug) = repo.split_once('/')?;
            let azure = AzureRepo::of_linked(host, slug).ok()?;
            Ref::WorkItem {
                organization: Some(azure.organization),
                id: *id,
            }
        }
        _ => return None,
    };
    let repo = thing.repo()?.to_owned();
    Some((named.to_string(), On::Named { named }, repo))
}

/// Whether `proposal` acts on `thing`, an issue or a work item a follow-through follows.
pub(in crate::inbox::actions) fn acts_on(thing: &Thing, proposal: &Proposal) -> bool {
    let Some(On::Named { named }) = &proposal.on else {
        return false;
    };
    match (thing, named) {
        (
            Thing::Issue { repo, number },
            Ref::Issue {
                repo: named,
                number: n,
            },
        ) => repo.eq_ignore_ascii_case(named) && number == n,
        (Thing::WorkItem { repo, id }, Ref::WorkItem { id: n, .. }) => {
            id == n
                && proposal
                    .repo
                    .as_deref()
                    .is_some_and(|named| named.eq_ignore_ascii_case(repo))
        }
        _ => false,
    }
}
