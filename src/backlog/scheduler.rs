//! One pass can submit at most one plan. The boss serializes passes per repository.

use super::*;
use crate::github::Repo;
use crate::plan::NamedIssue;
use crate::plan_draft::{Ask, Subject};
use crate::pulls::reviews::Author;

#[async_trait::async_trait]
pub(crate) trait Boss: Sync {
    fn now(&self) -> u64;
    fn running(&self, host: &str) -> Vec<Running>;
    async fn board(&self, repo: &str) -> Result<Tracker>;
    /// The login of the first of `authors` who can't write to the tracker's repository.
    async fn outsider(&self, config: &TrackerConfig, authors: &[Author]) -> Result<Option<String>>;
    /// None while the boss isn't admitting new work.
    async fn draft(&self, ask: Ask) -> Result<Option<ReadyPlan>>;
    async fn prepare(&self, text: &str);
    fn start(&self, id: &str, text: String) -> Result<()>;
}

impl Run {
    pub(crate) fn active(&self) -> bool {
        self.settings.enabled && !self.settings.paused
    }

    fn can_start(&self, now: u64) -> bool {
        self.active()
            && !self.awaiting_release()
            && self.current.len() < self.settings.set_size
            && self
                .last_start_unix
                .is_none_or(|last| now >= last.saturating_add(self.settings.gap_secs))
    }
}

fn reason(error: anyhow::Error) -> String {
    crate::redact::redact(&format!("{error:#}")).0
}

async fn read_source(boss: &dyn Boss, tracker: &Tracker, number: u64) -> Result<Source> {
    let read = tracker.issue_source(number).await?;
    let outsider = if read.unknown_author {
        Some("a deleted account".to_owned())
    } else {
        boss.outsider(&tracker.config, &read.authors).await?
    };
    Ok(Source {
        sha256: read.sha256,
        outsider,
    })
}

pub(crate) async fn tick(profile: &Profile, key: &str, boss: &dyn Boss) -> Result<()> {
    let saved = Backlogs::load(profile)?;
    let Some(run) = saved.0.get(key).filter(|r| r.settings.enabled) else {
        return Ok(());
    };
    let (host, repo) = key.split_once('/').context("invalid backlog repository")?;
    let since = run.since_unix.unwrap_or_else(|| boss.now());
    // Do not make completion depend on GitHub answering a board read.
    let journal = follow::Journal::read(profile, key, since, &boss.running(host))?;
    let ready = Backlogs::update_key(profile, key.to_owned(), |run| {
        run.since_unix.get_or_insert(since);
        // Passes are serialized. A marker left by a previous pass has no model
        // reply we can safely recover or ask for a second time.
        if let Some(number) = run.drafting.take() {
            run.refuse_draft(
                number,
                "Draft interrupted; review the plan before retrying".into(),
            );
        }
        run.follow(profile, &journal)?;
        Ok(run.can_start(boss.now()))
    })?;
    if !ready {
        return Ok(());
    }
    let tracker = boss.board(repo).await?;
    ensure!(Backlogs::key(&tracker.config) == key, "tracker changed");
    let items = tracker.backlog_items().await?;
    let running = boss.running(host);
    let journal = follow::Journal::read(profile, key, since, &running)?;
    let candidate = tracker.decide(
        profile,
        &items,
        &running,
        boss.now(),
        Some(&journal),
        |run, status| {
            Ok(status.next.into_iter().next().map(|next| {
                if next.action == Action::Draft {
                    run.drafting = Some(next.number);
                }
                (next.number, next.action, run.plan(next.number).cloned())
            }))
        },
    )?;
    let Some((number, action, previous)) = candidate else {
        return Ok(());
    };
    let text = match action {
        Action::Start => previous.context("missing approved plan")?.text,
        Action::Draft => {
            let ask = Ask {
                issue: Some(Subject::Issue(NamedIssue::Qualified {
                    repo: tracker.config.repo.clone(),
                    number,
                })),
                ..Default::default()
            };
            // Read before the drafter reads the issue, so that a change made while it drafts
            // shows as one at the start.
            let draft = async {
                let source = read_source(boss, &tracker, number).await?;
                Ok(boss.draft(ask).await?.map(|plan| (plan, source)))
            }
            .await;
            let saved = Backlogs::update(profile, &tracker.config, |run| {
                // A model reply never replaces an edit or approval made while it ran.
                if run.drafting != Some(number) {
                    return Ok(None);
                }
                run.drafting = None;
                if run.plan(number) != previous.as_ref() || run.refused.contains_key(&number) {
                    return Ok(None);
                }
                let due = run.settings.auto_draft
                    && run.grace_started_unix.get(&number).is_some_and(|start| {
                        boss.now() >= start.saturating_add(run.settings.grace_secs)
                    });
                match draft {
                    Ok(Some((plan, source))) if due => run.save_draft(number, plan, source),
                    Ok(Some((plan, _))) => {
                        run.save_plan(number, plan, false);
                        run.refuse_draft(
                            number,
                            "Planning settings changed; review the draft".into(),
                        );
                    }
                    Ok(None) => return Ok(None),
                    Err(error) => run.refuse_draft(number, reason(error)),
                }
                Ok(run
                    .plan(number)
                    .filter(|p| p.approved && run.active())
                    .map(|p| p.text.clone()))
            })?;
            let Some(text) = saved else { return Ok(()) };
            text
        }
    };

    // Both drafting and fetching clones can take minutes. Check blockers, other
    // plans, order, approval and the owner's latest settings again at the start.
    boss.prepare(&text).await;
    let items = tracker.backlog_items().await?;
    let automatic = Backlogs::load(profile)?
        .get(&tracker.config)
        .is_some_and(|run| run.sources.contains_key(&number));
    let source = if automatic {
        Some(read_source(boss, &tracker, number).await?)
    } else {
        None
    };
    let now = boss.now();
    let id = crate::runs::new_run_id();
    let running = boss.running(host);
    let journal = follow::Journal::read(profile, key, since, &running)?;
    let reserved = tracker.decide(
        profile,
        &items,
        &running,
        now,
        Some(&journal),
        |run, status| {
            let Some(next) = status.next.first() else {
                return Ok(None);
            };
            if next.number != number
                || next.action != Action::Start
                || run.plan(number).is_none_or(|plan| plan.text != text)
            {
                return Ok(None);
            }
            if run.outdated(number, source.as_ref()) {
                // Its grace period is over, so the next pass drafts it from what it says now.
                run.discard_draft(number);
                return Ok(None);
            }
            let previous_start = run.last_start_unix;
            let text = run.reserve(next, now, source.as_ref())?;
            for n in std::iter::once(number).chain(next.folded.iter().copied()) {
                run.runs.insert(n, id.clone());
            }
            Ok(Some((previous_start, text)))
        },
    )?;
    if let Some((previous_start, text)) = reserved
        && let Err(error) = boss.start(&id, text)
    {
        // No plan started. Don't send an empty set to the release flow or
        // consume a slot forever; the owner can fix and approve the plan again.
        Backlogs::update(profile, &tracker.config, |run| {
            ensure!(run.run_id(number) == Some(&id), "reservation changed");
            run.current.retain(|n| run.runs.get(n) != Some(&id));
            run.runs.retain(|_, run_id| *run_id != id);
            if run.last_start_unix == Some(now) {
                run.last_start_unix = previous_start;
            }
            run.refuse_draft(number, reason(error));
            Ok(())
        })?;
    }
    Ok(())
}

/// A set stays in the backlog until the release flow durably reaches Deployed.
/// Issue numbers are never reused in this run, so a previous release cannot
/// acknowledge the next set, even if the owner changed the wait setting.
pub(crate) fn pending_set(profile: &Profile, repo: &Repo) -> Result<Vec<u64>> {
    let key = format!("{}/{}", repo.host, repo.slug).to_ascii_lowercase();
    let saved = Backlogs::load(profile)?;
    Ok(saved
        .0
        .get(&key)
        .filter(|r| r.active() && r.settings.wait_for_release && r.awaiting_release())
        .map(|r| r.current.clone())
        .unwrap_or_default())
}

pub(crate) fn deployed(profile: &Profile, repo: &Repo, set: &[u64]) -> Result<()> {
    if set.is_empty() {
        return Ok(());
    }
    let key = format!("{}/{}", repo.host, repo.slug).to_ascii_lowercase();
    Backlogs::update_key(profile, key, |run| {
        if run.current == set && run.awaiting_release() {
            run.released()?;
        }
        Ok(())
    })
}

#[cfg(test)]
pub(crate) mod tests;
