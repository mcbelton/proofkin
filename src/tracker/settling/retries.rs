//! A merged run can have unfinished closes even if its parent is already closed,
//! belongs to a person, or never acquired the step as a sub-issue. Find these runs
//! in the saved-run index, independently of the tracker's list of open parents.

use super::*;
use crate::runs::index::RunIndex;
use crate::tracker::cleanup::Busy;

pub(crate) type Notify<'a> = dyn Fn(&str, String) + Sync + 'a;

/// How long a pending close is retried before it is left for a person.
const RETRY_DAYS: u64 = 7;

/// The run issues a pass retried, by number.
#[derive(Default)]
pub(super) struct Parents {
    pub(super) retried: HashSet<u64>,
    pub(super) closed: Vec<u64>,
    /// Those it won't try again: they leave the tracker's open runs too.
    pub(super) left: HashSet<u64>,
}

pub(super) struct Retries<'a> {
    dir: PathBuf,
    runs: BTreeMap<(String, String), Vec<String>>,
    busy: Busy,
    notify: &'a Notify<'a>,
}

impl<'a> Retries<'a> {
    pub(super) async fn load(profile: &Profile, notify: &'a Notify<'a>) -> Result<Self> {
        let dir = profile.runs_dir();
        let index = RunIndex::open(&dir);
        let going = profile.runs_in_progress_dir();
        let (runs, busy) = tokio::task::spawn_blocking(move || -> Result<_> {
            let mut runs = BTreeMap::<_, Vec<String>>::new();
            for (id, entry) in index.kept().1 {
                if let Some((host, repo)) = entry.superseding.pending_tracker() {
                    runs.entry((host.to_ascii_lowercase(), repo.to_ascii_lowercase()))
                        .or_default()
                        .push(id);
                }
            }
            let busy = if runs.is_empty() {
                Busy::default()
            } else {
                Busy::read(&going)?
            };
            Ok((runs, busy))
        })
        .await??;
        Ok(Self {
            dir,
            runs,
            busy,
            notify,
        })
    }

    fn ids(&self, config: &TrackerConfig) -> Option<&Vec<String>> {
        self.runs.get(&(
            config.host.to_ascii_lowercase(),
            config.repo.to_ascii_lowercase(),
        ))
    }

    pub(super) fn has(&self, config: &TrackerConfig) -> bool {
        self.ids(config).is_some()
    }

    pub(super) fn include_other(
        &self,
        profile: &Profile,
        configs: &mut Vec<TrackerConfig>,
    ) -> Result<()> {
        for (host, repo) in self.runs.keys() {
            let (store, config) = Slot::for_repo(profile, repo, host, Slot::Main)?;
            if matches!(store, OpenRuns::Other(_)) && !configs.iter().any(|c| c.same_repo(&config))
            {
                configs.push(config);
            }
        }
        Ok(())
    }

    pub(super) async fn run(&self, tracker: &Tracker, parents: &mut Parents) {
        let Some(ids) = self.ids(&tracker.config) else {
            return;
        };
        for id in ids {
            if let Err(e) = self.retry_run(tracker, id, parents).await {
                (self.notify)(
                    "warn",
                    format!(
                        "Tracker: settling run {id}: {}",
                        safe(&format!("{e:#}"), 500)
                    ),
                );
            }
        }
    }

    async fn retry_run(&self, tracker: &Tracker, id: &str, parents: &mut Parents) -> Result<()> {
        // A manual sync and the timer (or another process) may see the same index.
        crate::profile::validate_name(id)?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join(id).join("settling.lock"))?;
        lock.try_lock()?;
        let mut run = RunRecord::load(&self.dir, id)?;
        if run.id != id || !superseding::succeeded(&run) || run::merged_pulls(&run).is_none() {
            bail!("not a passed run with merged pull requests");
        }
        let mut tracked = run.tracked.take().context("no tracking record")?;
        let parent = tracked.issue.clone().context("no run issue")?;
        let (host, repo) = parent.location().context("invalid run issue URL")?;
        if !tracker.config.host.eq_ignore_ascii_case(host)
            || !tracker.config.repo.eq_ignore_ascii_case(repo)
        {
            bail!("the run's tracker changed");
        }
        let mut pending: Vec<_> = tracked.pending_closes.clone().into_iter().collect();
        // Read the parent after the step closes, so its sub-issue counts are fresh.
        pending.sort_by_key(|(_, issue)| *issue == parent);
        let before = tracked.clone();
        let now = crate::runs::unix_now();
        tracked.date_pending(now);
        for (node, reference) in pending {
            let is_parent = reference == parent;
            if is_parent {
                parents.retried.insert(reference.number);
            }
            let label = match reference.location() {
                Some((_, repo)) => format!("{repo}#{}", reference.number),
                None => format!("issue #{}", reference.number),
            };
            let prefix = format!("Retry closing {label}: ");
            let result = self
                .retry_issue(tracker, &node, &reference, &run, is_parent, &mut tracked)
                .await;
            let pending_for = now.saturating_sub(tracked.pending_since[&node]);
            let result = match result {
                Err(e) if pending_for >= RETRY_DAYS * 24 * 60 * 60 => Ok(Outcome::Stop(format!(
                    "left open after {RETRY_DAYS} days of retries: {}; close it by hand once \
                     this is resolved",
                    safe(&format!("{e:#}"), 500)
                ))),
                result => result,
            };
            let (level, message) = match result {
                Ok(Outcome::Completed { just_closed }) => {
                    tracked.pending_closes.remove(&node);
                    let done = tracked.completed.get_or_insert_default();
                    if !done.contains(&reference) {
                        done.push(reference.clone());
                        tracked.completed_late.insert(reference.url.clone(), now);
                    }
                    if is_parent && just_closed {
                        parents.closed.push(reference.number);
                    }
                    (
                        "info",
                        if just_closed {
                            "closed as completed"
                        } else {
                            "already completed"
                        }
                        .to_owned(),
                    )
                }
                Ok(Outcome::Stop(why)) => {
                    tracked.pending_closes.remove(&node);
                    if is_parent {
                        parents.left.insert(reference.number);
                    }
                    ("warn", why)
                }
                Err(e) => ("warn", safe(&format!("{e:#}"), 500)),
            };
            let message = format!("{prefix}{message}");
            // Keep the original problem and latest retry, not an unbounded log of
            // identical waits for another run or a person's open sub-issue. The feed
            // says each problem once too.
            if tracked.close_problems.contains(&message) {
                continue;
            }
            (self.notify)(level, format!("Tracker: run {id}: {message}"));
            if level == "warn" {
                tracked.close_problems.retain(|p| !p.starts_with(&prefix));
                tracked.close_problems.push(message);
            }
        }
        tracked.date_pending(now);
        if tracked != before {
            let dir = self.dir.clone();
            let id = id.to_owned();
            tokio::task::spawn_blocking(move || {
                RunRecord::update_saved(&dir, &id, |record| {
                    let saved = record.tracked.as_mut().context("no tracking record")?;
                    if saved.pending_closes != before.pending_closes || saved.issue != before.issue
                    {
                        bail!("the pending closes changed during settlement");
                    }
                    saved.pending_closes = tracked.pending_closes;
                    saved.pending_since = tracked.pending_since;
                    saved.close_problems = tracked.close_problems;
                    saved.completed_late.extend(tracked.completed_late);
                    let done = saved.completed.get_or_insert_default();
                    for issue in tracked.completed.into_iter().flatten() {
                        if !done.contains(&issue) {
                            done.push(issue);
                        }
                    }
                    Ok(true)
                })
            })
            .await??;
        }
        Ok(())
    }

    async fn retry_issue(
        &self,
        tracker: &Tracker,
        node: &str,
        reference: &IssueRef,
        run: &RunRecord,
        is_parent: bool,
        tracked: &mut TrackedRun,
    ) -> Result<Outcome> {
        // An error is for what a later check can fix; anything else stops the retries.
        let stop = |why: &str| Ok(Outcome::Stop(why.to_owned()));
        let Some((host, repo)) = reference.location() else {
            return stop("left open: its saved URL is invalid");
        };
        if !host.eq_ignore_ascii_case(&tracker.config.host) {
            return stop("left open: the issue is on another host than the tracker");
        }
        let n = reference.number;
        let (mut found, missing) = tracker.find_issues_in(repo, &[n]).await?;
        let Some(issue) = found.remove(&n) else {
            let missing = &missing[&n];
            if missing.gone {
                return stop(&format!(
                    "left open: the issue no longer exists in {repo} (deleted or transferred)"
                ));
            }
            bail!("could not read the issue: {missing}");
        };
        if issue.id != node || issue.number != n {
            return stop("left open: another issue has its number now");
        }
        if is_parent {
            for sub in issue.subs.iter().filter(|s| s.open) {
                let confirmed = tracked.completed.iter().flatten().any(|i| i.url == sub.url);
                // A restart can lose a step's reference, and the first read of
                // its parent can fail. Recover it by the same marker as finish.
                let missing = sub.repo.eq_ignore_ascii_case(repo)
                    && run.steps.iter().any(|s| {
                        matches!(s.state, StepState::Done { .. })
                            && !tracked.steps.contains_key(&s.step.id)
                            && std::iter::once(&run.id)
                                .chain(&run.resumes)
                                .any(|id| made_for_step(sub, id, &s.step.id))
                    });
                if confirmed || (missing && sub.reopened) {
                    let note = format!(
                        "Left {}#{} open because it was reopened",
                        sub.repo, sub.number
                    );
                    if !tracked.close_problems.contains(&note) {
                        (self.notify)("warn", format!("Tracker: {note}"));
                        tracked.close_problems.push(note);
                    }
                } else if missing {
                    tracked
                        .pending_closes
                        .insert(sub.id.clone(), StepIssue::from(sub).reference());
                }
            }
        }
        if issue.completed {
            return Ok(Outcome::Completed { just_closed: false });
        }
        if !issue.open {
            return stop("already closed, not as completed");
        }
        if issue.reopened_since(tracked.accepted_reopens.get(node))
            || tracked.completed.iter().flatten().any(|i| i == reference)
        {
            return stop("left open because it was reopened");
        }
        if is_parent {
            if !made_by_a_run(&issue) {
                return stop("left open because it is not a run's own issue");
            }
            if issue.summary.0 < issue.summary.1 || issue.subs.iter().any(|s| s.open) {
                bail!("the run still has open sub-issues");
            }
        } else if !self.still_owns(run, tracked, &issue, reference)? {
            return stop(
                "left open because it no longer names this run and its step, as when a later run \
                 takes it over",
            );
        }
        if self.busy.has(reference) || tracker.in_use(&issue) {
            bail!("another run still works on it");
        }
        let mut ops = vec![StepIssue::from(&issue).close()];
        if let Some(item) = &issue.item {
            ops.extend(tracker.status_op(item, Status::Done));
        }
        let mut results = tracker.run_ops("RetryClose", ops).await.into_iter();
        results.next().context("no reply to closeIssue")??;
        for error in results.filter_map(Result::err) {
            (self.notify)(
                "warn",
                format!(
                    "Tracker: updating {repo}#{n} on the board: {}",
                    safe(&format!("{error:#}"), 500)
                ),
            );
        }
        Ok(Outcome::Completed { just_closed: true })
    }

    /// Whether step issue `issue` is still `run`'s: its plan named it, or its text names the
    /// step and the run or one it resumes, directly or not, as a resumed run leaves the text
    /// as it was. Fails when one of those runs can't be read, so it can't tell.
    fn still_owns(
        &self,
        run: &RunRecord,
        tracked: &TrackedRun,
        issue: &Issue,
        reference: &IssueRef,
    ) -> Result<bool> {
        let known = |s: &&crate::runs::StepRecord| tracked.steps.get(&s.step.id) == Some(reference);
        if run
            .steps
            .iter()
            .filter(known)
            .any(|s| s.step.issue.is_some())
        {
            return Ok(true);
        }
        // One found by its marker isn't among the known ones: any step may be its.
        let found = !run.steps.iter().any(|s| known(&s));
        let steps: Vec<&str> = run
            .steps
            .iter()
            .filter(|s| found || known(s))
            .map(|s| s.step.id.as_str())
            .collect();
        let mut seen = HashSet::new();
        let mut next = Some(run.id.clone());
        while let Some(id) = next.filter(|id| seen.insert(id.clone())) {
            if steps.iter().any(|step| made_for_step(issue, &id, step)) {
                return Ok(true);
            }
            next = if id == run.id {
                run.resumes.clone()
            } else {
                RunRecord::load(&self.dir, &id)
                    .with_context(|| format!("reading run {id}, which it resumes"))?
                    .resumes
            };
        }
        Ok(false)
    }
}

enum Outcome {
    Completed {
        just_closed: bool,
    },
    /// No later check can close it: why.
    Stop(String),
}
