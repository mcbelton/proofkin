//! Merging a dependency bot's pull request whose CI passes (#2529). With the setting on, a
//! [`super::look`] reviews the diff of each open Dependabot or Renovate pull request whose CI
//! passes and that updates no major version ([`super::review`]). Once its diff passes, the boss
//! merges it as it merges a plan's pull request, with no model:
//!
//! - at the head it reviewed, once GitHub reports that head ready as it reports a pull request
//!   no peer follows: open into the repository's branch, its checks passed, mergeable, no open
//!   review thread, and no review asking for changes;
//! - only as the base branch's rules allow, never bypassing them, through its merge queue when
//!   they require one (#2496);
//! - not while a merge freeze or a failing-main hold holds the repository's merges.
//!
//! One that a plan takes over, or supersedes, isn't merged. One the review holds, or whose merge
//! is refused, waits for its owner, which the feed says once for each head and reason. Each
//! merge goes to the feed and the audit.

use anyhow::{Context, Result, bail};
use async_trait::async_trait;

use super::review::{Diffs, review_pull};
use super::{BotPull, Github, Planner, State, Update, clip, now_ms, record};
use crate::github::Repo;
use crate::plan::superseded::bot;
use crate::profile::Profile;
use crate::pulls::retry::PullRef;
use crate::repo_lessons::{By, audit_repo, merge_hold};

/// Whether GitHub reports a bot's pull request ready to merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ready {
    /// It can merge at `head`: `id` is its node ID.
    Ready { id: String, head: String },
    /// Not yet, and why.
    Waiting(String),
}

/// What merging a bot's pull request asks of its repository's host (GitHub; a fake in tests).
#[async_trait]
pub trait Merges: Diffs {
    /// Whether pull request `pull` of `repo` is ready to merge, its head holding `head`, the
    /// commit the review read.
    async fn ready(&self, repo: &Repo, pull: &BotPull, head: &str) -> Result<Ready>;
    /// Merges pull request `pull` of `repo`, whose node ID is `id`, at `head`, as its base
    /// branch's rules allow: true once merged, false when their merge queue has it (#2496).
    async fn merge(&self, repo: &Repo, pull: &BotPull, id: &str, head: &str) -> Result<bool>;
}

/// The first 12 characters of `commit`.
fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

/// `updates`, in words: `lopdf 0.38.0 to 0.42.0, serde to 1.0.2`.
fn named(updates: &[Update]) -> String {
    updates
        .iter()
        .take(5)
        .map(|u| match &u.from {
            Some(from) => format!("{} {from} to {}", u.package, u.to),
            None => format!("{} to {}", u.package, u.to),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Follows bot pull request `pull` of `repo`, whose CI passes, as `by`, which the boss last
/// left as `had` (see the module's docs): reviews its diff, and merges it through `merges` when
/// it passes and GitHub reports it ready at the head reviewed. What waits for its owner, and
/// each merge, goes to `planner`'s feed.
pub(super) async fn follow(
    profile: &Profile,
    merges: &dyn Merges,
    planner: &dyn Planner,
    repo: &Repo,
    pull: &BotPull,
    had: Option<&State>,
    by: &By,
) -> Result<()> {
    let them = format!("{}#{}", repo.slug, pull.number);
    let Some(bot) = bot(&pull.author) else {
        bail!("{them} isn't a Dependabot or Renovate pull request");
    };
    let reviewed = review_pull(merges, repo, pull).await?;
    let head = reviewed.head.clone();
    // Its owner hears once of each head and reason it waits for them.
    let hold = |why: String| -> Result<()> {
        if matches!(had, Some(State::Held { why: was, head: at }) if *was == why && *at == head) {
            return Ok(());
        }
        record(
            profile,
            repo,
            pull,
            bot,
            State::Held {
                why: why.clone(),
                head: head.clone(),
            },
        )?;
        planner.tell(
            "info",
            &format!(
                "{bot}'s pull request {them} waits for you at {}: its CI passes, but {why}",
                short(&head)
            ),
        );
        Ok(())
    };
    if !reviewed.clean() {
        return hold(format!(
            "the boss's review of its diff holds it: {}",
            reviewed.held.join("; ")
        ));
    }
    let id = match merges.ready(repo, pull, &head).await? {
        Ready::Ready { id, head: ready } if ready == head => id,
        // Its head moved since the review: the next look reviews the new one.
        Ready::Ready { .. } | Ready::Waiting(_) => return Ok(()),
    };
    if merge_hold(profile, repo)?.is_some() {
        return Ok(());
    }
    let merged = match merges.merge(repo, pull, &id, &head).await {
        Ok(merged) => merged,
        Err(e) => {
            let why = clip(&crate::redact::redact(&format!("{e:#}")).0, 300);
            return hold(format!("its merge was refused: {why}"));
        }
    };
    let queued = matches!(had, Some(State::Queued { head: at, .. }) if *at == head);
    if !merged && queued {
        return Ok(());
    }
    let updates = named(&super::updates(&pull.title, &pull.body).unwrap_or_default());
    let at_ms = now_ms();
    let (state, done) = if merged {
        let state = State::Merged {
            head: head.clone(),
            at_ms,
        };
        (state, "merged by the boss")
    } else {
        let state = State::Queued {
            head: head.clone(),
            at_ms,
        };
        (state, "added to its base branch's merge queue by the boss")
    };
    record(profile, repo, pull, bot, state)?;
    audit_repo(
        profile,
        repo,
        by,
        &pull.title,
        format!(
            "{bot}'s pull request {them} {done} at {} once its CI passed and its diff passed the \
             review: it updates {updates}",
            short(&head)
        ),
    );
    planner.tell(
        "info",
        &format!(
            "{bot}'s pull request {them} {done}: its CI passed, and its diff changes only \
             {updates}"
        ),
    );
    Ok(())
}

#[async_trait]
impl Merges for Github<'_> {
    async fn ready(&self, repo: &Repo, pull: &BotPull, head: &str) -> Result<Ready> {
        use crate::github::{UnattendedPull, UnattendedSeen};
        let creds = self.creds(repo).await?;
        let state = creds.pull_request_state(&repo.slug, pull.number).await?;
        let data = crate::pulls::reviews::confirmed(state)?;
        let pr = &data["repository"]["pullRequest"];
        if pr["state"].as_str() != Some("OPEN") {
            return Ok(Ready::Waiting("GitHub doesn't report it open".into()));
        }
        if pr["baseRefName"].as_str() != Some(repo.branch.as_str()) {
            return Ok(Ready::Waiting(format!(
                "its base branch isn't {}: the boss merges bot pull requests only into it",
                repo.branch
            )));
        }
        if pr["mergeable"].as_str() == Some("CONFLICTING")
            || pr["mergeStateStatus"].as_str() == Some("BEHIND")
        {
            return Ok(Ready::Waiting(format!(
                "it is behind {} or in conflict with it: its bot updates it",
                repo.branch
            )));
        }
        if creds.changes_requested(&repo.slug, pull.number).await? {
            return Ok(Ready::Waiting("a review asks for changes".into()));
        }
        let branch = pr["headRefName"]
            .as_str()
            .context("GitHub didn't name the pull request's branch")?;
        let pull_ref = PullRef {
            number: pull.number,
            url: pull.url.clone(),
        };
        let checked = creds
            .check_unattended_pull(
                &repo.host,
                &repo.slug,
                &pull_ref,
                branch,
                head,
                &mut UnattendedSeen::default(),
            )
            .await;
        Ok(match checked {
            Ok(UnattendedPull::Ready { id, ready }) => Ready::Ready {
                id,
                head: ready.head,
            },
            Ok(UnattendedPull::Waiting(why)) => Ready::Waiting(why),
            Ok(UnattendedPull::Merged | UnattendedPull::Closed) => {
                Ready::Waiting("GitHub reports it merged or closed".into())
            }
            // Failed checks, open threads, a head that isn't clean: not ready, in its words.
            Err(error) => Ready::Waiting(format!("{error:#}")),
        })
    }

    async fn merge(&self, repo: &Repo, pull: &BotPull, id: &str, head: &str) -> Result<bool> {
        let creds = self.creds(repo).await?;
        let ready = crate::protocol::ReadyPullRequest {
            url: pull.url.clone(),
            number: pull.number,
            head: head.to_owned(),
            without_ci: None,
        };
        let start = creds.merge_plan_pull(&repo.slug, id, &ready).await?;
        Ok(start == crate::github::MergeStart::Merged)
    }
}
