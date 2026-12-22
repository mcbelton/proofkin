//! The Inbox's actions engine (#2188): the handlers the owner configures, each for a kind of
//! request triage names, and what they do with the Inbox's triaged requests of their kind.
//!
//! - A [`Handler`] (see [`handlers`]) handles one kind of request: its instructions, skills
//!   and read-only MCP tools, picked and checked as a stand-in topic's are; where it takes
//!   requests; the actions it may take, each with a policy (`off`, `practice`, `ask` or `auto`)
//!   per repository, approving at `ask` by default; whether it practices, every change drafted
//!   for the owner to grade, or is live; whether `auto` acts only while the owner is away, or
//!   always; whether it follows what its requests name until it is done; and its daily budget.
//!   Triage names the kinds the handlers handle (see [`crate::inbox::triage::actions`]). They
//!   are kept across restarts in `inbox/handlers.json`, and changed through the web UI's API
//!   and `proofkin inbox action`.
//! - The engine (see [`engine`]) runs each handler that is on, on the Inbox's requests waiting
//!   for the owner whose triage names its kind, whatever source they came from: Proofkin's
//!   rules first (see [`rules`]), the stand-in's own (#1785), so that it acts only for askers
//!   in the owner's organization, in places only the organization reads; then the owner's
//!   model, given the request's items only as data in envelopes, which proposes only actions
//!   the handler may take.
//! - Each run is kept in the Inbox (see [`runs`]) and in the agent's audit log, and counts on
//!   the handler's daily budget of model calls and Work IQ calls, apart from the live
//!   stand-in's.
//! - Each action a run proposes goes by its policy in its repository now (see [`policies`]):
//!   `off`, nothing happens; `practice`, its action drafts the exact change it would make, for
//!   the owner to grade; `ask`, the exact change waits for the owner's sign-off, and exactly
//!   that change is made once they sign it off; `auto`, it is made at once, within the
//!   handler's limits. Approving stays the owner's: on its own only in the repositories they
//!   opt in, while automatic approvals aren't forbidden, read again just before each approval.
//!   By the away rule, `auto` acts only while the owner is away, unless they chose always for
//!   the handler. By the Rule of Two (see [`rule_of_two`]), `auto` asks instead for every
//!   change of a handler that reads untrusted text, reaches private data and acts outside
//!   Proofkin. At `ask`, a narrow standing approval the owner granted signs a change off for
//!   them: one action in one repository, for 30 days, never for a merge to the default branch,
//!   a new audience or wider access (see [`standing`]). Each change made goes in the agent's
//!   audit log. A practice draft is never sent, and a handler goes live only once the owner
//!   confirmed where its real posts go (see [`live`]).
//! - The actions (see [`act`]): replying in the Teams thread and to the mail, commenting on a
//!   work item or an issue, commenting on or reviewing a pull request in its threads,
//!   approving it, drafting and starting a plan on the owner's peers, and filing a work item
//!   or an issue. Everything they post carries the AI label, and goes only to askers in the
//!   owner's organization and to places outsiders can't read, checked again when it is made.
//!   Built-in handlers, such as #2189's pull request reviews (see [`pr_review`]) and #2193's
//!   assigned work (see [`assigned_work`]), plug in through [`builtin`], and reach the actions
//!   there. A built-in's own rules may decline a request before any model is asked: a pull
//!   request too big to review, or the owner's own, gets a polite reply and is handed over to
//!   the owner. They may also decide proposals themselves, as #2189's reviews post a review's
//!   findings as threads and approve a clean one, while the model writes the reply; and a
//!   request waits while what they started for it runs, such as a review on the owner's squad.
//!   #2618's built-ins answer questions about a repository (see [`repo_question`]) or about a
//!   status (see [`status_question`]), and plan a fix for a build failure on a pull request the
//!   owner opened by hand (see [`build_failure`]), within limits Proofkin checks itself (see
//!   [`limits`]).
//! - The owner undoes a change made, where its host allows (see [`undo`]): a reply or a
//!   comment deleted, an approval withdrawn, a work item deleted, an issue closed.
//! - A handler with a follow follows what a request it ran on named (a pull request, a work item
//!   or an issue, a mail or Teams thread) until what it waits for comes, within a time bound
//!   and a number of runs (see [`follows`]): it looks every so often with the account the host
//!   needs, or listens to a pull request's events on github.com, and a change runs the handler
//!   again on what changed. Past its bounds, it tells the people it was acting with that the
//!   owner takes over, and hands the request over to them. The assigned-work handler follows
//!   each plan it started through instead, until its pull request merges, reporting progress on
//!   its issue or work item (see [`assigned_work::through`]).
//!
//! The handlers and their runs are the owner's alone, as the Inbox is (see
//! [`crate::inbox::owners_only`]): they stay on the owner's machine, in owner-only files, and
//! are never sent to peers. A pull request review that #2189's handler runs on the owner's
//! squad gets the pull request's own texts and diff, never the request's items. A repository
//! question's answer that #2618's handler runs on the repository's squad gets the question and
//! its thread, each in an envelope of its own, and changes nothing (see [`repo_question`]).

pub mod act;
pub mod assigned_work;
pub mod build_failure;
pub mod builtin;
pub mod engine;
pub mod follows;
pub mod handlers;
pub mod limits;
pub mod live;
pub mod policies;
pub mod pr_review;
pub mod repo_question;
pub mod rule_of_two;
pub mod rules;
pub mod runs;
pub mod standing;
pub mod status_question;
#[cfg(test)]
mod tests;
pub mod undo;
pub mod working;

pub use act::{Acting, Action, Change, Draft, ItemText, Made, Planner, Started};
pub use assigned_work::AssignedWork;
pub use builtin::{About, BuiltIn, Declined, Gathered, Material, ReplyTo, Ruled, Ruling, Scope};
pub use engine::{Engine, Looked, Tools, spawn};
pub use follows::{FollowStatus, Followed, Follows, Listener, Seen, Thing, Through, Watched};
pub use handlers::{
    ActionKind, ActionPolicy, AutoWhen, Budget, Follow, Handler, HandlerChange, Handlers, Mode,
    Policy, Refused, Saved, Until, Where,
};
pub use policies::{Edit, Grading, Refusal, Tally};
pub use rule_of_two::RuleOfTwo;
pub use runs::{Acted, Ended, Graded, On, Outcome, Proposal, Run, Runs, SignedOff, Status};

use crate::inbox::Request;
use crate::profile::Profile;

/// The requests of `requests` a handler still works on at `now`, in seconds since the Unix
/// epoch, each with why it isn't deleted (#3523): a handler's run on it is under way (see
/// [`working`]); a follow follows it still; a proposal of a run on it waits for the owner's
/// sign-off, or is being made or undone; or a pull request review or a repository question's
/// answer runs for it. A practice draft waiting for a grade doesn't count: it goes with the
/// request (see [`forget`]). It reads only `profile`'s files; a delete calls it under the
/// requests' lock, so that no run starts on them meanwhile.
pub fn at_work(
    profile: &Profile,
    requests: &[&Request],
    now: u64,
) -> anyhow::Result<crate::inbox::requests::AtWork> {
    let mut at_work = crate::inbox::requests::AtWork::new();
    if requests.is_empty() {
        return Ok(at_work);
    }
    let follows = Follows::load(profile)?;
    let runs = Runs::load(profile)?;
    for request in requests {
        let follow = follows.following().find(|f| f.request == request.id);
        let busy = |status: Status| {
            runs.runs
                .iter()
                .filter(|run| run.request == request.id)
                .flat_map(|run| run.proposals.iter().map(move |p| (run, p)))
                .find(|(_, p)| p.acted.as_ref().is_some_and(|a| a.status == status))
        };
        let why = if let Some(mark) = working::of(profile, &request.id, now) {
            Some(format!(
                "the {} handler runs on it now: try again once its run ends",
                mark.handler
            ))
        } else if let Some(follow) = follow {
            Some(format!(
                "the {} handler's follow still follows {}: stop the follow first",
                follow.handler,
                follow.thing.describe()
            ))
        } else if let Some((run, p)) = busy(Status::Asking) {
            Some(format!(
                "the {} handler's proposal to {} waits for your sign-off: decline it first",
                run.handler, p.target
            ))
        } else if let Some((run, p)) = busy(Status::Making) {
            Some(format!(
                "the {} handler's proposal to {} is being made",
                run.handler, p.target
            ))
        } else if let Some((run, p)) = busy(Status::Undoing) {
            Some(format!(
                "the {} handler's proposal to {} is being undone",
                run.handler, p.target
            ))
        } else {
            pr_review::task::running(profile, request, now)
                .or_else(|| repo_question::answer::running(profile, &request.id, now))
        };
        if let Some(why) = why {
            at_work.insert(request.id.clone(), why);
        }
    }
    Ok(at_work)
}

/// Removes from `profile`'s Inbox what the handlers kept of requests `ids`, deleted for good
/// (#3523): their runs, with their drafts, summaries and grades, their follows, with what a look
/// quoted, and the repository questions' answers to them. A pull request review stays: it is of
/// the pull request, and holds none of a request's text. Each file is written only when it
/// changes.
pub fn forget(profile: &Profile, ids: &[String]) -> anyhow::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let gone = |request: &String| ids.contains(request);
    Runs::update(profile, |runs| {
        runs.runs.retain(|run| !gone(&run.request));
        runs.unread.retain(|unread| !gone(&unread.request));
        Ok(())
    })?;
    Follows::update(profile, |follows| {
        follows.follows.retain(|follow| !gone(&follow.request));
        Ok(())
    })?;
    repo_question::answer::Questions::update(profile, |questions| {
        questions
            .questions
            .retain(|question| !gone(&question.request));
        Ok(())
    })
}

/// Removes from `profile`'s Inbox at `now` the handlers' runs older than the retention period
/// of `retention_secs` (see [`runs::prune`]), the follows that ended longer ago (see
/// [`follows::prune`]), and the pull request reviews and the repository questions' answers
/// started longer ago (see [`pr_review::prune`] and [`repo_question::prune`]).
pub fn prune(profile: &Profile, now: u64, retention_secs: u64) -> anyhow::Result<usize> {
    follows::prune(profile, now, retention_secs)?;
    pr_review::prune(profile, now, retention_secs)?;
    repo_question::prune(profile, now, retention_secs)?;
    runs::prune(profile, now, retention_secs)
}
