//! How long the drafts this agent finished took, by reasoning effort (#4403), so the page can
//! say how long one usually takes. The profile keeps each effort's last times and nothing else
//! of a draft: not its goal, nor its plan.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;

use crate::models::EFFORTS;
use crate::store::{FileLock, write_atomic_private};

/// How many of an effort's last drafts are kept.
const KEPT: usize = 20;

/// The fewest drafts at an effort that say how long one usually takes.
const FEWEST: usize = 3;

/// Each effort's last drafts, in milliseconds, oldest first.
type Times = BTreeMap<String, VecDeque<u64>>;

/// How long most of the last drafts at an effort took, in seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Usual {
    pub(crate) effort: String,
    pub(crate) from_secs: u64,
    pub(crate) to_secs: u64,
    /// How many drafts it was worked out from.
    pub(crate) drafts: usize,
}

/// The times kept in `path` (none without the file, or if it doesn't hold times: they are
/// measured again).
fn load(path: &Path) -> Result<Times> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Times::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Keeps in `path` that a draft at `effort` took `took`, from its request to its answer.
pub(crate) fn keep(path: &Path, effort: &str, took: Duration) -> Result<()> {
    let effort = effort.trim().to_ascii_lowercase();
    if !EFFORTS.contains(&effort.as_str()) {
        return Ok(());
    }
    let _lock = FileLock::acquire(path)?;
    let mut times = load(path)?;
    let last = times.entry(effort).or_default();
    last.push_back(u64::try_from(took.as_millis()).unwrap_or(u64::MAX));
    while last.len() > KEPT {
        last.pop_front();
    }
    write_atomic_private(path, &serde_json::to_vec(&times)?)
}

/// How long drafts usually take, for each effort with enough drafts kept in `path`, from the
/// least effort to the most.
pub(crate) fn usual(path: &Path) -> Result<Vec<Usual>> {
    let times = load(path)?;
    Ok(EFFORTS
        .iter()
        .filter_map(|effort| {
            let last = times.get(*effort)?;
            let (from, to) = most(last.iter().copied().collect())?;
            Some(Usual {
                effort: (*effort).to_owned(),
                from_secs: from / 1000,
                to_secs: to.div_ceil(1000),
                drafts: last.len(),
            })
        })
        .collect())
}

/// The shortest range that holds four fifths of `times`, rounded down, which leaves out one
/// outlier even of three (none: too few times).
fn most(mut times: Vec<u64>) -> Option<(u64, u64)> {
    if times.len() < FEWEST {
        return None;
    }
    times.sort_unstable();
    let held = times.len() * 4 / 5;
    times
        .windows(held)
        .map(|range| (range[0], range[held - 1]))
        .min_by_key(|(from, to)| to - from)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The range leaves out a draft that took far longer or shorter than the rest, needs three
    /// drafts, and covers an effort's last 20 only. An effort nobody knows isn't kept.
    #[test]
    fn the_usual_time_is_the_range_of_most_of_an_efforts_last_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("times.json");
        let took = |effort: &str, secs: &[u64]| {
            for secs in secs {
                keep(&path, effort, Duration::from_millis(secs * 1000 + 1)).unwrap();
            }
        };
        let usual_of = |effort: &str| {
            let all = usual(&path).unwrap();
            let one = all.into_iter().find(|usual| usual.effort == effort)?;
            Some((one.from_secs, one.to_secs, one.drafts))
        };
        took("low", &[60, 70]);
        assert_eq!(usual(&path).unwrap(), []);
        took("low", &[900]);
        assert_eq!(usual_of("low"), Some((60, 71, 3)));
        took("high", &[300, 2, 360, 330, 340, 310, 320, 3000, 350, 305]);
        assert_eq!(usual_of("high"), Some((300, 361, 10)));
        took("high", &[100; 20]);
        assert_eq!(usual_of("high"), Some((100, 101, 20)));
        assert_eq!(usual_of("low"), Some((60, 71, 3)));

        took("turbo", &[1, 1, 1]);
        let kept: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(kept.as_object().unwrap().len(), 2, "{kept}");
        assert_eq!(kept["low"], serde_json::json!([60_001, 70_001, 900_001]));
    }
}
