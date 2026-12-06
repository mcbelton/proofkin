//! The boss's merge queues: with automatic merges and the strict merge queue (see
//! [`crate::profile::PlanMergeQueue`]), ready pull requests merge one at a time per
//! repository, in the order they became ready. The queues live in one file per profile
//! (`merge-queue.json`), shared by the profile's running plans: the file's order is the
//! queue's order. Each plan marks its entries seen while it runs; an entry not seen for
//! [`STALE`] was left behind by a boss that stopped, and readers drop it.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// How long an entry stays without its plan marking it seen.
pub const STALE: Duration = Duration::from_secs(5 * 60);

/// How often a plan with queued pull requests reads the queues again.
pub const POLL: Duration = Duration::from_secs(1);

/// A ready pull request waiting for its turn to merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The repository's queue: its host and owner/repo, in lowercase.
    pub repo: String,
    /// The repository as people read it (owner/repo).
    pub slug: String,
    pub number: u64,
    pub url: String,
    /// The plan run (or, for a run without an ID, the plan's own token) and its step.
    pub run: String,
    pub step: String,
    /// When its plan last marked it seen (milliseconds since the Unix epoch).
    pub seen: u64,
}

impl Entry {
    /// An entry for pull request `number` of `slug` on `host`, seen now.
    pub fn new(host: &str, slug: &str, number: u64, url: &str, run: &str, step: &str) -> Self {
        Self {
            repo: repo_key(host, slug),
            slug: slug.to_owned(),
            number,
            url: url.to_owned(),
            run: run.to_owned(),
            step: step.to_owned(),
            seen: now_ms(),
        }
    }

    fn is(&self, run: &str, step: &str) -> bool {
        self.run == run && self.step == step
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Queues {
    #[serde(default)]
    entries: Vec<Entry>,
}

/// The queue key of a repository.
pub fn repo_key(host: &str, slug: &str) -> String {
    format!("{host}/{slug}").to_ascii_lowercase()
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

fn fresh(entry: &Entry, now: u64) -> bool {
    now.saturating_sub(entry.seen) < u64::try_from(STALE.as_millis()).unwrap_or(u64::MAX)
}

/// The queued pull requests in order, without stale entries.
pub fn read(path: &Path) -> Vec<Entry> {
    let now = now_ms();
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Queues>(&text).ok())
        .unwrap_or_default()
        .entries
        .into_iter()
        .filter(|entry| fresh(entry, now))
        .collect()
}

/// Changes the queues under their lock, dropping stale entries first; returns them after.
pub fn update(path: &Path, change: impl FnOnce(&mut Vec<Entry>)) -> Result<Vec<Entry>> {
    let _lock = crate::store::FileLock::acquire(path)?;
    let mut entries = read(path);
    change(&mut entries);
    let text = serde_json::to_vec_pretty(&Queues {
        entries: entries.clone(),
    })?;
    crate::store::write_atomic(path, &text)
        .with_context(|| format!("writing the merge queue ({})", path.display()))?;
    Ok(entries)
}

/// Puts `entry` at the end of its repository's queue, or, if its step is queued already,
/// keeps its place and updates it.
pub fn join(path: &Path, entry: Entry) -> Result<Vec<Entry>> {
    update(path, |entries| {
        if let Some(queued) = entries.iter_mut().find(|e| e.is(&entry.run, &entry.step)) {
            *queued = entry;
        } else {
            entries.push(entry);
        }
    })
}

/// Takes the steps' pull requests out of the queues.
pub fn leave(path: &Path, run: &str, steps: &[&str]) -> Result<Vec<Entry>> {
    update(path, |entries| {
        entries.retain(|entry| !(entry.run == run && steps.contains(&entry.step.as_str())));
    })
}

/// Marks the run's steps' entries seen now, so no reader drops them.
pub fn mark_seen(path: &Path, run: &str, steps: &[&str]) -> Result<Vec<Entry>> {
    let now = now_ms();
    update(path, |entries| {
        for entry in entries
            .iter_mut()
            .filter(|entry| entry.run == run && steps.contains(&entry.step.as_str()))
        {
            entry.seen = now;
        }
    })
}

/// Whether the step's pull request is the first in its repository's queue.
pub fn is_first(entries: &[Entry], run: &str, step: &str) -> bool {
    entries
        .iter()
        .find(|entry| entry.is(run, step))
        .is_some_and(|me| {
            entries
                .iter()
                .find(|entry| entry.repo == me.repo)
                .is_some_and(|first| first.is(run, step))
        })
}

/// The step's place in its repository's queue, in words: "2nd in the merge queue for
/// acme/app, after #5".
pub fn place(entries: &[Entry], run: &str, step: &str) -> Option<String> {
    let me = entries.iter().find(|entry| entry.is(run, step))?;
    let queue: Vec<&Entry> = entries.iter().filter(|e| e.repo == me.repo).collect();
    let index = queue.iter().position(|entry| entry.is(run, step))?;
    let mut text = format!("{} in the merge queue for {}", ordinal(index + 1), me.slug);
    if let Some(previous) = index.checked_sub(1).map(|i| queue[i]) {
        text += &format!(", after #{}", previous.number);
    }
    Some(text)
}

/// The places of a run's queued pull requests, by step.
pub fn places_for_run(path: &Path, run: &str) -> Vec<(String, String)> {
    let entries = read(path);
    entries
        .iter()
        .filter(|entry| entry.run == run)
        .filter_map(|entry| Some((entry.step.clone(), place(&entries, run, &entry.step)?)))
        .collect()
}

fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(slug: &str, number: u64, run: &str, step: &str) -> Entry {
        Entry::new("github.com", slug, number, "", run, step)
    }

    #[test]
    fn pull_requests_queue_per_repository_in_the_order_they_joined() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        join(&path, entry("acme/app", 5, "r1", "a")).unwrap();
        join(&path, entry("acme/other", 9, "r2", "b")).unwrap();
        let entries = join(&path, entry("Acme/App", 7, "r2", "c")).unwrap();
        assert!(is_first(&entries, "r1", "a"));
        assert!(is_first(&entries, "r2", "b"));
        assert!(!is_first(&entries, "r2", "c"));
        assert_eq!(
            place(&entries, "r2", "c").as_deref(),
            Some("2nd in the merge queue for Acme/App, after #5")
        );
        assert_eq!(
            place(&entries, "r2", "b").as_deref(),
            Some("1st in the merge queue for acme/other")
        );
        // Joining again keeps the place; leaving and joining again goes to the end.
        let entries = join(&path, entry("acme/app", 5, "r1", "a")).unwrap();
        assert!(is_first(&entries, "r1", "a"));
        leave(&path, "r1", &["a"]).unwrap();
        let entries = join(&path, entry("acme/app", 5, "r1", "a")).unwrap();
        assert!(is_first(&entries, "r2", "c"));
        assert_eq!(
            place(&entries, "r1", "a").as_deref(),
            Some("2nd in the merge queue for acme/app, after #7")
        );
        assert_eq!(
            places_for_run(&path, "r2"),
            vec![
                (
                    "b".to_owned(),
                    "1st in the merge queue for acme/other".to_owned()
                ),
                (
                    "c".to_owned(),
                    "1st in the merge queue for Acme/App".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn an_entry_its_boss_stopped_marking_seen_leaves_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        let mut old = entry("acme/app", 5, "r1", "a");
        old.seen = now_ms() - u64::try_from(STALE.as_millis()).unwrap() - 1;
        update(&path, |entries| entries.push(old)).unwrap();
        let entries = join(&path, entry("acme/app", 7, "r2", "b")).unwrap();
        assert!(is_first(&entries, "r2", "b"));
        assert_eq!(read(&path).len(), 1);
        assert_eq!(ordinal(11), "11th");
        assert_eq!(ordinal(22), "22nd");
        assert_eq!(ordinal(103), "103rd");
    }
}
