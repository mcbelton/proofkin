//! Merging a dependency bot's pull request whose CI passes (#2529). With the setting on, a
//! [`super::look`] reviews the diff of each open Dependabot or Renovate pull request whose CI
//! passes and that updates no major version ([`super::review`]). Once its diff passes, the boss
//! merges it as it merges a plan's pull request, with no model:
//!
//! - at the head it reviewed, once GitHub reports that head ready as it reports a pull request
//!   no peer follows: open into the repository's branch, its checks passed, mergeable, no open
//!   review thread, and no review asking for changes;
//! - under the strict merge queue (`proofkin plans merge-queue strict`, the default), only once
//!   that head holds the base branch's current commit, as the boss's own pull requests merge
//!   only once their CI ran on it: one behind it, its bot is asked to rebase (`@dependabot
//!   rebase`, or Renovate's rebase checkbox), once for each head, and a later look reviews the
//!   rebased head;
//! - only as the base branch's rules allow, never bypassing them, through its merge queue when
//!   they require one (#2496);
//! - not while a merge freeze or a failing-main hold holds the repository's merges;
//! - not when the repository's setting keeps merges with its owner (#4620), or can't be read:
//!   one the boss added to the merge queue before that, it takes out first, whatever its CI and
//!   the review of its diff say since.
//!
//! One that a plan takes over, or supersedes, isn't merged. One that changes a version's first
//! non-zero number, which Cargo and npm count as breaking (lopdf 0.38 to 0.42), isn't merged
//! either. One the review holds, or whose merge is refused, waits for its owner, which the feed
//! says once for each head and reason. Each merge goes to the feed and the audit.

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde_json::json;

use super::review::{Diffs, review_pull};
use super::{BotPull, Github, Handled, Planner, Records, State, Update, clip, now_ms, record};
use crate::github::{MergeRefusal, MergeStart, Repo, StillMay};
use crate::profile::{PlanMergeQueue, Profile};
use crate::project::StepRepo;
use crate::protocol::ReadyPullRequest;
use crate::pulls::retry::PullRef;
use crate::repo_lessons::{By, audit_repo, merge_hold};
use crate::tracker::GhApi;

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
    /// branch's rules allow (#2496), unless `still_may` says no right before it does (#4620).
    async fn merge(
        &self,
        repo: &Repo,
        pull: &BotPull,
        id: &str,
        head: &str,
        still_may: StillMay<'_>,
    ) -> Result<MergeStart>;
    /// Takes pull request `pull` of `repo`, which [`Self::merge`] added at `head`, out of its
    /// base branch's merge queue (#4620). An error leaves it there.
    async fn dequeue(&self, repo: &Repo, pull: &BotPull, head: &str) -> Result<()>;
    /// Whether commit `head` of `repo` doesn't hold the current commit of its branch.
    async fn behind(&self, repo: &Repo, head: &str) -> Result<bool>;
    /// Asks `bot`, which opened pull request `pull` of `repo`, to rebase it on its base branch.
    async fn rebase(&self, repo: &Repo, pull: &BotPull, bot: &str) -> Result<()>;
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

/// Why `repo` keeps the merges of its bots' pull requests with its owner (#4620), if it does.
pub(super) fn kept_by(profile: &Profile, repo: &Repo) -> Option<String> {
    let repo = StepRepo {
        host: Some(repo.host.clone()),
        slug: repo.slug.clone(),
    };
    crate::owner_keeps::keeps_merge_outside_plans(profile, repo)
}

/// Takes bot pull request `pull` of `repo` out of its base branch's merge queue, where the boss
/// added it earlier as `had` says, once the repository keeps its merges with its owner (#4620).
/// While it can't, the feed says once that the queue will still merge it, and the next look tries
/// again. Returns whether that was all to do with it now.
pub(super) async fn withdraw(
    profile: &Profile,
    merges: &dyn Merges,
    planner: &dyn Planner,
    repo: &Repo,
    pull: &BotPull,
    had: &Handled,
) -> Result<bool> {
    let Some(at) = had.queued_at() else {
        return Ok(false);
    };
    let Some(why) = kept_by(profile, repo) else {
        return Ok(false);
    };
    let (bot, them) = (&had.bot, format!("{}#{}", repo.slug, pull.number));
    if let Err(e) = merges.dequeue(repo, pull, at).await {
        let (at_ms, stays) = match &had.state {
            State::Queued { at_ms, stays, .. } => (*at_ms, *stays),
            // What a plan does with it stays recorded.
            State::Taking { .. } | State::Taken { .. } | State::Failed { .. } => return Err(e),
            _ => (now_ms(), false),
        };
        if !stays {
            let state = State::Queued {
                head: at.to_owned(),
                at_ms,
                stays: true,
            };
            record(profile, repo, pull, bot, state)?;
            let failed = clip(&crate::redact::redact(&format!("{e:#}")).0, 300);
            planner.tell(
                "warn",
                &format!(
                    "{bot}'s pull request {them} is in its base branch's merge queue already, \
                     which will merge it, though {why}: the boss couldn't take it out ({failed})"
                ),
            );
        }
        return Ok(true);
    }
    let left = matches!(had.state, State::Queued { .. });
    Records::update(&profile.dir, repo, |records| {
        if let Some(handled) = records.pulls.get_mut(&pull.number) {
            handled.in_queue = None;
            if left {
                handled.state = State::Held {
                    why: why.clone(),
                    head: at.to_owned(),
                };
            }
        }
    })?;
    // Its owner heard already of one that waits for them for another reason.
    if left {
        planner.tell(
            "info",
            &format!(
                "{bot}'s pull request {them} waits for you at {}: it is no longer in its base \
                 branch's merge queue, as {why}",
                short(at)
            ),
        );
    }
    Ok(true)
}

/// Records that the boss is about to ask for the merge of `pull` of `repo` at `head`, which may
/// add it to its base branch's merge queue: [`withdraw`] finds it there though the boss stops
/// before it records the answer (#4620). Returns what the boss had recorded of it.
fn intend(
    profile: &Profile,
    repo: &Repo,
    pull: &BotPull,
    bot: &str,
    head: &str,
) -> Result<Option<Handled>> {
    Records::update(&profile.dir, repo, |records| {
        let had = records.pulls.get(&pull.number).cloned();
        let mut handled = had.clone().unwrap_or_else(|| Handled {
            title: clip(&pull.title, super::MAX_TITLE),
            url: pull.url.clone(),
            bot: bot.to_owned(),
            in_queue: None,
            state: State::Queued {
                head: head.to_owned(),
                at_ms: now_ms(),
                stays: false,
            },
        });
        handled.in_queue = Some(head.to_owned());
        records.pulls.insert(pull.number, handled);
        had
    })
}

/// Puts back what the boss `had` recorded of `pull` of `repo` before [`intend`]: the merge queue
/// didn't take it.
fn not_queued(profile: &Profile, repo: &Repo, pull: &BotPull, had: Option<Handled>) -> Result<()> {
    Records::update(&profile.dir, repo, |records| {
        match had {
            Some(had) => records.pulls.insert(pull.number, had),
            None => records.pulls.remove(&pull.number),
        };
    })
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
    let Some(bot) = pull.bot() else {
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
    let updates = super::updates(&pull.title, &pull.body).unwrap_or_default();
    let breaking: Vec<&Update> = updates
        .iter()
        .filter(|update| update.breaking() != Some(false))
        .collect();
    if !breaking.is_empty() {
        let breaking: Vec<Update> = breaking.into_iter().cloned().collect();
        return hold(format!(
            "it updates {}, which Cargo's and npm's version ranges count as breaking: the boss \
             merges only compatible updates on its own",
            named(&breaking)
        ));
    }
    // The repository may keep merges with its owner (#4620), asked again right before the merge.
    let kept = || kept_by(profile, repo);
    if let Some(why) = kept() {
        return hold(why);
    }
    if merge_hold(profile, repo)?.is_some() {
        return Ok(());
    }
    // Under the strict merge queue, it merges only once its CI ran on its base's current commit.
    let strict = profile.reload()?.config.plan_merge_queue == PlanMergeQueue::Strict;
    if strict && merges.behind(repo, &head).await? {
        if matches!(had, Some(State::Rebasing { head: at, .. }) if *at == head) {
            return Ok(());
        }
        if let Err(e) = merges.rebase(repo, pull, bot).await {
            let why = clip(&crate::redact::redact(&format!("{e:#}")).0, 300);
            return hold(format!(
                "it is behind {}, and asking {bot} to rebase it failed: {why}",
                repo.branch
            ));
        }
        let state = State::Rebasing {
            head: head.clone(),
            at_ms: now_ms(),
        };
        record(profile, repo, pull, bot, state)?;
        planner.tell(
            "info",
            &format!(
                "{bot}'s pull request {them} passed the review at {}, which is behind {}: the \
                 boss asked {bot} to rebase it, and merges it once its CI passes on the rebased \
                 head",
                short(&head),
                repo.branch
            ),
        );
        return Ok(());
    }
    let id = match merges.ready(repo, pull, &head).await? {
        Ready::Ready { id, head: ready } if ready == head => id,
        // Its head moved since the review: the next look reviews the new one.
        Ready::Ready { .. } | Ready::Waiting(_) => return Ok(()),
    };
    if let Some(why) = kept() {
        return hold(why);
    }
    let still_may = || kept().is_none();
    let before = intend(profile, repo, pull, bot, &head)?;
    let merged = match merges.merge(repo, pull, &id, &head, &still_may).await {
        Ok(MergeStart::Merged) => true,
        Ok(MergeStart::Queued) => false,
        // Back at the boss's setting already, the next look merges it.
        Ok(MergeStart::Kept) => {
            not_queued(profile, repo, pull, before)?;
            return kept().map_or(Ok(()), hold);
        }
        Err(e) => {
            // Without a clear answer, the queue may have taken it.
            if (e.downcast_ref::<MergeRefusal>()).is_some_and(|refused| refused.passes().is_none())
            {
                not_queued(profile, repo, pull, before)?;
            }
            let why = clip(&crate::redact::redact(&format!("{e:#}")).0, 300);
            return hold(format!("its merge was refused: {why}"));
        }
    };
    let queued = matches!(had, Some(State::Queued { head: at, .. }) if *at == head);
    if !merged && queued {
        return Ok(());
    }
    let updates = named(&updates);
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
            stays: false,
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

/// Pull request `pull` of `repo`, ready at `head` on its branch's commit `base_commit`.
fn ready_at(repo: &Repo, pull: &BotPull, head: &str, base_commit: String) -> ReadyPullRequest {
    ReadyPullRequest {
        url: pull.url.clone(),
        number: pull.number,
        head: head.to_owned(),
        base: repo.branch.clone(),
        base_commit,
        without_ci: None,
    }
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

    async fn merge(
        &self,
        repo: &Repo,
        pull: &BotPull,
        id: &str,
        head: &str,
        still_may: StillMay<'_>,
    ) -> Result<MergeStart> {
        let creds = self.creds(repo).await?;
        let base_commit = creds.plan_pull_base(&repo.slug, pull.number).await?.commit;
        let ready = ready_at(repo, pull, head, base_commit);
        creds
            .merge_plan_pull(&repo.slug, id, &ready, still_may, &|_| Ok(()))
            .await
    }

    async fn dequeue(&self, repo: &Repo, pull: &BotPull, head: &str) -> Result<()> {
        let creds = self.creds(repo).await?;
        let ready = ready_at(repo, pull, head, String::new());
        creds.leave_merge_queue(&repo.slug, &ready).await
    }

    async fn behind(&self, repo: &Repo, head: &str) -> Result<bool> {
        let creds = self.creds(repo).await?;
        creds.base_missing(&repo.slug, &repo.branch, head).await
    }

    /// Dependabot rebases on its `@dependabot rebase` command; Renovate on the rebase checkbox
    /// it puts in its pull request's description.
    async fn rebase(&self, repo: &Repo, pull: &BotPull, bot: &str) -> Result<()> {
        let api = GhApi::new(self.creds(repo).await?);
        let slug = &repo.slug;
        let number = pull.number;
        if bot == "Dependabot" {
            let body = json!({ "body": "@dependabot rebase" });
            api.rest(
                "POST",
                &format!("repos/{slug}/issues/{number}/comments"),
                Some(&body),
            )
            .await?;
            return Ok(());
        }
        let found = api
            .rest("GET", &format!("repos/{slug}/pulls/{number}"), None)
            .await?;
        let text = found["body"].as_str().unwrap_or_default();
        let unchecked = "- [ ] <!-- rebase-check -->";
        if !text.contains(unchecked) {
            bail!("its description has no rebase checkbox to tick");
        }
        let body = json!({ "body": text.replacen(unchecked, "- [x] <!-- rebase-check -->", 1) });
        api.rest(
            "PATCH",
            &format!("repos/{slug}/pulls/{number}"),
            Some(&body),
        )
        .await?;
        Ok(())
    }
}
