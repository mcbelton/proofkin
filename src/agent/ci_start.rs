//! A pull request step whose CI didn't start on its head (#1367): its card and the feed say
//! so, and the step, which holds the branch, starts CI again with an empty commit of the
//! head's tree once GitHub's status page reports Actions operational, at most
//! [`CI_RESTARTS`] times for a head and the empty commits it pushed on it; then it waits
//! for its owner. Its owner's Run CI again pushes one at once. On a host that queues its CI
//! again without a commit (Azure DevOps' build validations, #1396), it queues it instead, as
//! often. None of this is a CI failure: no CI fix round runs and no attempt is spent.
//!
//! The count outlives a restart of the agent, such as an upgrade's (#2898): the step, sent
//! again, reads its empty commits back from the pull request's branch, and the queues it
//! noted in the folder's clone for its pull request, so it doesn't start CI again on its own
//! as often again. Until it reads them back, it starts none on its own.

use iroh::EndpointId;

use super::Inner;
use super::pull_rounds::pull_request_wait;
use crate::github::{ActionsStatus, CiNotStarted};
use crate::protocol::{Progress, Waiting};
use crate::pulls::{Opened, PullHead, PullRequestAsk, PullRequests, Updated};
use crate::shares::Share;

/// How many empty commits a step pushes on its own to start CI again on a head, counting
/// those it pushed on the empty commits before it, until its owner steps in.
pub(super) const CI_RESTARTS: u32 = 2;

/// The first line of the message of each empty commit a step pushes to start CI again.
pub(super) const CI_RESTART_SUBJECT: &str = "Start CI again";

/// The empty commits a pull request step pushed to start CI again, or the times it queued its
/// host's CI again on a head (on Azure Repos, its build validations).
#[derive(Default)]
pub(super) struct CiRestarts {
    /// The last one it pushed (or the head it queued CI on), and how many it pushed or queued
    /// in a row up to it: on any other head (a round's or a person's push), the count starts
    /// again.
    last: Option<(String, u32)>,
    /// Whether it queued CI again rather than pushing empty commits.
    queued: bool,
    /// Which CI that didn't start the feed last heard of (its head and why).
    told: String,
}

impl CiRestarts {
    /// How many it pushed in a row up to `head`.
    fn on(&self, head: &str) -> u32 {
        match &self.last {
            Some((commit, pushes)) if commit == head => *pushes,
            _ => 0,
        }
    }

    /// Reads back how many it pushed or queued in a row up to `head` of `branch` in folder
    /// `share`, for pull request `number`, when it doesn't know `head` (#2898): a restart of
    /// this agent, such as an upgrade's, forgot them. Why it couldn't read them, if it
    /// couldn't: it reads them again at its next look, and until then starts no CI on its
    /// own.
    async fn read_back(
        &mut self,
        pulls: &dyn PullRequests,
        share: &str,
        branch: &str,
        head: &str,
        number: u64,
    ) -> Option<String> {
        if self.last.as_ref().is_some_and(|(commit, _)| commit == head) {
            return None;
        }
        let read = async {
            let (repo, creds) = pulls.merge_repository(share).await?;
            if let Some(queued) = creds.ci_queued(&repo, head, number).await? {
                return anyhow::Ok((queued, true));
            }
            let pushed = creds
                .ci_restart_commits(&repo, branch, head, CI_RESTART_SUBJECT)
                .await?;
            Ok((pushed, false))
        };
        match read.await {
            Ok((times, queued)) => {
                self.last = Some((head.to_owned(), times));
                self.queued = queued;
                None
            }
            Err(error) => Some(format!("{error:#}")),
        }
    }
}

/// What a step does about CI that didn't start on its head.
pub(super) enum CiStart {
    /// It pushed this empty commit: CI starts again on it.
    Pushed(String),
    /// It queued its host's CI again on the head, without a commit.
    Queued,
    /// It waits, saying this.
    Waiting(String, Waiting),
}

impl Inner {
    /// What pull request step `task_id` of `id` does about `found`, CI that didn't start on
    /// its head `tip`: it pushes an empty commit of the head's tree when its owner `asked`
    /// (Run CI again), or on its own while it pushed fewer than [`CI_RESTARTS`] in a row up
    /// to this head and GitHub's status page reports Actions operational (a host without a
    /// status page Proofkin reads counts as operational). Otherwise it waits: for Actions to
    /// be operational, for the status page to answer, or, after its pushes, for its owner.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn start_ci_again(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        ask: &PullRequestAsk,
        tip: &PullHead,
        found: &CiNotStarted,
        asked: bool,
        restarts: &mut CiRestarts,
    ) -> CiStart {
        let redact = |text: &str| crate::redact::redact(text).0;
        // Its notice of the CI it started answers its owner's ask.
        let answer = || {
            if asked && let Some(asks) = self.pull_asks(id, task_id) {
                asks.answer();
            }
        };
        let unread = restarts
            .read_back(pulls, &share.name, &ask.branch, &tip.commit, opened.number)
            .await;
        let pushes = restarts.on(&tip.commit);
        let status = pulls.actions_status(&share.name).await;
        let mut said = found.describe();
        if let Ok(Some(status)) = &status
            && let Some(incident) = &status.incident
        {
            said += &format!("; GitHub's status page reports an open Actions incident: {incident}");
        }
        let said = redact(&said);
        // Once for each head and why: a status page that answers only now and then mustn't
        // repeat it in the feed.
        let found_said = found.describe();
        if restarts.told != found_said {
            restarts.told = found_said;
            self.pull_notice(id, task_id, opened, &said);
        }
        let operational = status
            .as_ref()
            .is_ok_and(|status| status.as_ref().is_none_or(ActionsStatus::operational));
        if asked || (pushes < CI_RESTARTS && operational && unread.is_none()) {
            let n = pushes + 1;
            let short: String = tip.commit.chars().take(7).collect();
            // A host that queues its CI again (Azure DevOps) needs no commit.
            match pulls.queue_ci(&share.name, opened.number, found).await {
                Ok(Some(queued)) => {
                    restarts.last = Some((tip.commit.clone(), n));
                    restarts.queued = true;
                    let why = if asked {
                        "its owner asked to run CI again".to_owned()
                    } else {
                        format!("{n} of the {CI_RESTARTS} times it queues it on its own")
                    };
                    let mut note = format!("{queued} on `{short}` to start CI: {why}");
                    let recorded = async {
                        let (repo, creds) = pulls.merge_repository(&share.name).await?;
                        creds
                            .record_ci_queued(&repo, &tip.commit, opened.number, n)
                            .await
                    };
                    if let Err(error) = recorded.await {
                        note += &format!(" (couldn't record it in the folder's clone: {error:#})");
                    }
                    answer();
                    self.pull_notice(id, task_id, opened, &redact(&note));
                    return CiStart::Queued;
                }
                Ok(None) => {}
                Err(error) => {
                    return CiStart::Waiting(
                        redact(&format!("{said}; couldn't queue CI again: {error:#}")),
                        if asked {
                            Waiting::Person
                        } else {
                            Waiting::Github
                        },
                    );
                }
            }
            restarts.queued = false;
            let why = if asked {
                "its owner asked to run CI again".to_owned()
            } else {
                format!(
                    "GitHub reports Actions operational; empty commit {n} of the {CI_RESTARTS} it \
                     pushes on its own"
                )
            };
            let message = format!(
                "{CI_RESTART_SUBJECT}\n\n{said}.\n\nProofkin pushed this empty commit, with the tree of \
                 `{short}`, so that GitHub starts the pull request's CI again: {why}."
            );
            let pushed = async {
                let (repo, creds) = pulls.merge_repository(&share.name).await?;
                let record = serde_json::to_string(&Updated {
                    branch: ask.branch.clone(),
                    signed: ask.commit.clone(),
                    number: opened.number,
                    opening_timeouts: Updated::opening_timeouts(
                        &repo.path,
                        &ask.branch,
                        &ask.commit,
                        &tip.commit,
                    )
                    .await?,
                })?;
                creds
                    .push_empty_commit(
                        &repo,
                        &ask.branch,
                        &tip.commit,
                        &message,
                        crate::worktree::PR_UPDATES_REF,
                        &record,
                    )
                    .await
            }
            .await;
            return match pushed {
                Ok((commit, unrecorded)) => {
                    restarts.last = Some((commit.clone(), n));
                    let new: String = commit.chars().take(7).collect();
                    let mut note = format!(
                        "pushed `{new}`, an empty commit with the tree of `{short}`, to start CI \
                         again: {why}"
                    );
                    if let Some(unrecorded) = unrecorded {
                        note +=
                            &format!(" (couldn't record it in the folder's clone: {unrecorded})");
                    }
                    answer();
                    self.pull_notice(id, task_id, opened, &redact(&note));
                    CiStart::Pushed(commit)
                }
                Err(error) => CiStart::Waiting(
                    redact(&format!(
                        "{said}; couldn't push an empty commit to start CI again: {error:#}"
                    )),
                    if asked {
                        Waiting::Person
                    } else {
                        Waiting::Github
                    },
                ),
            };
        }
        let (next, waiting) = if pushes >= CI_RESTARTS {
            let restarted = if restarts.queued {
                format!("it queued CI again {pushes} times")
            } else {
                format!("it pushed {pushes} empty commits to start CI again")
            };
            (
                format!("{restarted}: waiting for you to run CI again or push a commit"),
                Waiting::Person,
            )
        } else if let Some(error) = unread {
            (
                format!(
                    "couldn't read back how many times it started CI again on this head \
                     ({error}): it reads it again at its next look, or run CI again"
                ),
                Waiting::Github,
            )
        } else {
            match &status {
                Err(error) => (
                    format!(
                        "couldn't read GitHub's status page ({error:#}): it starts CI again once \
                         the page reports Actions operational, or when you run CI again"
                    ),
                    Waiting::Github,
                ),
                Ok(_) => (
                    "it starts CI again once GitHub's status page reports Actions operational \
                     with no open incident, or when you run CI again"
                        .to_owned(),
                    Waiting::Github,
                ),
            }
        };
        CiStart::Waiting(redact(&format!("{said}; {next}")), waiting)
    }

    /// Tells the step's card, and its requester's owner in the feed, `text` (#1367).
    pub(super) fn pull_notice(&self, id: &EndpointId, task_id: u64, opened: &Opened, text: &str) {
        self.send_progress(
            id,
            task_id,
            Progress {
                notice: Some(format!("pull request #{}: {text}", opened.number)),
                ..pull_request_wait(opened, text, Waiting::Github)
            },
        );
    }
}
