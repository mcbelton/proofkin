//! One pass can submit at most one plan. The boss serializes passes per repository.

use super::follow::Live;
use super::*;
use crate::github::Repo;
use crate::plan::NamedIssue;
use crate::plan_draft::{Ask, Subject};
use crate::pulls::reviews::Author;
use crate::tracker::ResolvedIssue;

/// How long a pass that found nothing to start stands while nothing it knows of changes: an
/// issue in another repository can stop blocking an item without the boss hearing of it.
const LOOK_SECS: u64 = 5 * 60;
/// How soon a pass that failed, or whose plan the boss didn't take, is made again.
const RETRY_SECS: u64 = 60;

#[async_trait::async_trait]
pub(crate) trait Boss: Sync {
    fn now(&self) -> u64;
    fn live(&self, host: &str) -> Live;
    async fn board(&self, repo: &str) -> Result<Tracker>;
    /// The board's items as the boss keeps them, which costs GitHub little to ask for often.
    /// None until it has read them all.
    async fn kept_items(&self, repo: &str) -> Option<Vec<Item>>;
    /// The login of the first of `authors` who can't write to the tracker's repository.
    async fn outsider(&self, config: &TrackerConfig, authors: &[Author]) -> Result<Option<String>>;
    /// None while the boss isn't admitting new work.
    async fn draft(&self, ask: Ask) -> Result<Option<ReadyPlan>>;
    async fn prepare(&self, text: &str);
    /// False while the boss isn't admitting new work.
    fn start(&self, id: &str, text: String) -> Result<bool>;
}

/// What the last pass that read the whole board went by. Until some of it changes or `until`
/// passes, another read would find the same.
pub(crate) struct Idle {
    run: Run,
    running: Vec<(String, Vec<NamedIssue>)>,
    items: Option<Vec<Item>>,
    until: u64,
}

/// What the choice of an item depends on in the `running` plans, but not, say, their files.
fn working(running: &[Running]) -> Vec<(String, Vec<NamedIssue>)> {
    let plan = |plan: &Running| (plan.run.clone(), plan.issues.clone());
    running.iter().map(plan).collect()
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
    let issue = ResolvedIssue {
        repo: tracker.config.repository(),
        number,
    };
    let read = tracker.issue_source(&issue).await?;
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

pub(crate) async fn tick(
    profile: &Profile,
    key: &str,
    boss: &dyn Boss,
    idle: &mut Option<Idle>,
) -> Result<()> {
    let saved = Backlogs::load(profile)?;
    let Some(run) = saved.0.get(key).filter(|r| r.settings.enabled) else {
        return Ok(());
    };
    let (host, repo) = key.split_once('/').context("invalid backlog repository")?;
    let since = run.since_unix.unwrap_or_else(|| boss.now());
    // Do not make completion depend on GitHub answering a board read.
    let live = boss.live(host);
    let journal = follow::Journal::read(profile, key, since, &live)?;
    let run = Backlogs::update_key(profile, key.to_owned(), |run| {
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
        Ok(run.clone())
    })?;
    if !run.can_start(boss.now()) {
        return Ok(());
    }
    // Asked for before the board is read, so a change made meanwhile shows on the next pass.
    let kept = boss.kept_items(repo).await;
    let running = working(&live.running);
    if let Some(last) = idle
        && last.run == run
        && last.running == running
        && kept.is_some()
        && last.items == kept
        && boss.now() < last.until
    {
        return Ok(());
    }
    let last = idle.insert(Idle {
        run,
        running,
        items: kept,
        until: boss.now().saturating_add(RETRY_SECS),
    });
    let tracker = boss.board(repo).await?;
    ensure!(Backlogs::key(&tracker.config) == key, "tracker changed");
    let items = tracker.backlog_items().await?;
    let live = boss.live(host);
    let journal = follow::Journal::read(profile, key, since, &live)?;
    let now = boss.now();
    let candidate = tracker.decide(
        profile,
        &items,
        &live,
        now,
        Some(&journal),
        |run, status| {
            let deadline = status.deadline();
            let Some(next) = status.next.into_iter().next() else {
                last.run = run.clone();
                last.until = deadline.min(now.saturating_add(LOOK_SECS));
                return Ok(None);
            };
            if next.action == Action::Draft {
                run.drafting = Some(next.number);
            }
            Ok(Some((
                next.number,
                next.action,
                run.plan(next.number).cloned(),
            )))
        },
    )?;
    let Some((number, action, previous)) = candidate else {
        return Ok(());
    };
    let text = match action {
        Action::Start => previous.context("missing approved plan")?.text,
        Action::Draft => {
            let ask = Ask {
                issue: Some(Subject::Issue(crate::tracker::named_on(
                    profile,
                    &tracker.config.host,
                    &tracker.config.repo,
                    number,
                ))),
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
    let live = boss.live(host);
    let journal = follow::Journal::read(profile, key, since, &live)?;
    let reserved = tracker.decide(
        profile,
        &items,
        &live,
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
            let plan = &run.plans[&number];
            if let Some(why) = plan.misdirected(profile, &tracker.config, number, &live) {
                run.refuse_start(number, why);
                return Ok(None);
            }
            let before = run.clone();
            let text = run.reserve(next, now, source.as_ref())?;
            let items: Vec<_> = std::iter::once(number).chain(next.folded.clone()).collect();
            for &n in &items {
                run.runs.insert(n, id.clone());
            }
            Ok(Some((before, items, text)))
        },
    )?;
    let Some((before, items, text)) = reserved else {
        return Ok(());
    };
    let refused = match boss.start(&id, text) {
        Ok(true) => return Ok(()),
        Ok(false) => None,
        Err(error) => Some(reason(error)),
    };
    // No plan started. Don't send an empty set to the release flow or
    // consume a slot forever; put back what the start would have retried.
    Backlogs::update(profile, &tracker.config, |run| {
        ensure!(run.run_id(number) == Some(&id), "reservation changed");
        run.current.retain(|n| run.runs.get(n) != Some(&id));
        run.runs.retain(|_, run_id| *run_id != id);
        for n in items {
            if let Some(old) = before.runs.get(&n) {
                run.runs.insert(n, old.clone());
            }
            if let Some(old) = before.finished.get(&n) {
                run.finished.insert(n, old.clone());
            }
        }
        if let Some(&started) = before.grace_started_unix.get(&number) {
            run.grace_started_unix.insert(number, started);
        }
        if run.last_start_unix == Some(now) {
            run.last_start_unix = before.last_start_unix;
        }
        if let Some(why) = refused {
            run.refuse_start(number, why);
        }
        Ok(())
    })
}

/// The items of a finished set, each with its run. An item resumed since is in another run,
/// so an earlier release can't acknowledge its set.
pub(crate) type Set = BTreeMap<u64, String>;

impl Run {
    fn set(&self) -> Set {
        let run = |&n| (n, self.runs.get(&n).cloned().unwrap_or_default());
        self.current.iter().map(run).collect()
    }
}

fn waiting(profile: &Profile, repo: &Repo) -> Result<Option<Run>> {
    let key = format!("{}/{}", repo.host, repo.slug).to_ascii_lowercase();
    let run = Backlogs::load(profile)?.0.remove(&key);
    Ok(run.filter(|r| r.settings.wait_for_release && r.awaiting_release()))
}

/// A set stays in the backlog until the release flow durably reaches Deployed.
pub(crate) fn pending_set(profile: &Profile, repo: &Repo) -> Result<Set> {
    let run = waiting(profile, repo)?.filter(Run::active);
    Ok(run.map(|r| r.set()).unwrap_or_default())
}

/// The set waiting for a release, if all its runs finished by `merged_unix`.
pub(crate) fn covered_set(profile: &Profile, repo: &Repo, merged_unix: u64) -> Result<Set> {
    let set = waiting(profile, repo)?.map(|r| r.set()).unwrap_or_default();
    let dir = profile.runs_dir();
    let covered = set.values().all(|id| {
        crate::runs::RunRecord::load(&dir, id).is_ok_and(|run| run.finished_unix <= merged_unix)
    });
    Ok(if covered { set } else { Set::new() })
}

/// Counts `set` as released in `version`, once: later calls find another set, or none.
pub(crate) fn deployed(profile: &Profile, repo: &Repo, set: &Set, version: &str) -> Result<()> {
    if set.is_empty() {
        return Ok(());
    }
    let key = format!("{}/{}", repo.host, repo.slug).to_ascii_lowercase();
    Backlogs::update_key(profile, key, |run| {
        if run.set() == *set && run.awaiting_release() {
            run.released(version)?;
        }
        Ok(())
    })
}

#[cfg(test)]
pub(crate) mod tests;
