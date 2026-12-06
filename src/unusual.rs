//! Unusual delegation (#1211): a peer warns its owner, in the feed and on the Health card,
//! when a requester's tasks an hour, or the access its tasks use, is well above its usual,
//! before the requester's `tasks_per_hour` stops it.

use std::collections::{HashMap, VecDeque};

use iroh::EndpointId;
use serde::Serialize;

use crate::llm::Access;

const HOUR: u64 = 3600;
/// How long a requester's tasks count towards its usual.
const HISTORY: u64 = 7 * 24 * HOUR;
/// The most tasks kept for one requester (older ones go first).
const MAX_TASKS: usize = 4096;
/// The most requesters watched at once (the quietest go first).
const MAX_REQUESTERS: usize = 1024;
/// Tasks an hour that are never unusual, whatever the requester's usual.
const FLOOR: usize = 10;
/// How many earlier tasks make a requester's usual access.
const LEARNED: usize = 3;
/// How many warnings the Health card keeps.
const KEPT: usize = 50;
/// How long the Health card shows a warning.
const SHOWN: u64 = 24 * HOUR;

/// A warning that a requester delegates unusually.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Warning {
    /// When, in Unix milliseconds.
    pub ts_ms: u64,
    /// The requester's allowlist name.
    pub name: String,
    /// The requester's endpoint ID.
    pub id: String,
    pub text: String,
}

#[derive(Default)]
struct History {
    /// When each admitted task came (Unix seconds), and the access it used, oldest first.
    tasks: VecDeque<(u64, Access)>,
    /// When it was last warned about for its tasks an hour.
    warned: Option<u64>,
}

/// What each requester usually delegates, and the warnings it gave.
#[derive(Default)]
pub struct Watch {
    requesters: HashMap<EndpointId, History>,
    warnings: VecDeque<Warning>,
}

impl Watch {
    /// Records a task admitted from `id` (allowlisted as `name`, with its limit of
    /// `per_hour` tasks an hour) at `now` (Unix seconds), using `access`; gives a warning
    /// when its tasks this hour, or that access, is well above its usual.
    ///
    /// Its usual is the most tasks it delegated in any earlier hour of the last week. Tasks
    /// this hour are unusual above that, from twice that (at least 10) or the limit's last
    /// task, whichever comes first; never one alone. Its access is unusual above every
    /// access its earlier tasks (at least 3) used.
    pub fn admitted(
        &mut self,
        id: EndpointId,
        name: &str,
        now: u64,
        access: Access,
        per_hour: u32,
    ) -> Option<Warning> {
        if !self.requesters.contains_key(&id) && self.requesters.len() >= MAX_REQUESTERS {
            let quietest = self
                .requesters
                .iter()
                .min_by_key(|(_, h)| h.tasks.back().map_or(0, |(at, _)| *at))
                .map(|(id, _)| *id);
            if let Some(quietest) = quietest {
                self.requesters.remove(&quietest);
            }
        }
        let history = self.requesters.entry(id).or_default();
        while history
            .tasks
            .front()
            .is_some_and(|(at, _)| at.saturating_add(HISTORY) <= now)
            || history.tasks.len() >= MAX_TASKS
        {
            history.tasks.pop_front();
        }
        let this_hour = 1 + history
            .tasks
            .iter()
            .filter(|(at, _)| at.saturating_add(HOUR) > now)
            .count();
        // The busiest earlier clock hour, from tasks that came before this hour.
        let mut hours: HashMap<u64, usize> = HashMap::new();
        for (at, _) in history.tasks.iter().filter(|(at, _)| at + HOUR <= now) {
            *hours.entry(at / HOUR).or_default() += 1;
        }
        let usual = hours.values().copied().max().unwrap_or(0);
        let usual_access = history.tasks.iter().map(|(_, a)| *a).max();
        let earlier = history.tasks.len();
        history.tasks.push_back((now, access));

        let threshold = (2 * usual).max(FLOOR).min(per_hour.max(1) as usize).max(2);
        let busy = this_hour > usual
            && this_hour >= threshold
            && history
                .warned
                .is_none_or(|at| at.saturating_add(HOUR) <= now);
        let raised = earlier >= LEARNED && usual_access.is_some_and(|usual| access > usual);
        let text = if busy {
            history.warned = Some(now);
            let usual = match usual {
                0 => "it delegated none in an earlier hour this week".to_owned(),
                1 => "its usual is at most 1 an hour".to_owned(),
                n => format!("its usual is at most {n} an hour"),
            };
            format!(
                "{name} delegated {this_hour} tasks in the last hour; {usual} (its limit is \
                 {per_hour} an hour)"
            )
        } else if raised {
            format!(
                "{name} delegated a task with {access} access; its earlier tasks used at most {}",
                usual_access.unwrap_or_default()
            )
        } else {
            return None;
        };
        let warning = Warning {
            ts_ms: now.saturating_mul(1000),
            name: name.to_owned(),
            id: id.to_string(),
            text,
        };
        if self.warnings.len() >= KEPT {
            self.warnings.pop_front();
        }
        self.warnings.push_back(warning.clone());
        Some(warning)
    }

    /// The warnings of the last day at `now` (Unix seconds), newest first.
    pub fn recent(&self, now: u64) -> Vec<Warning> {
        self.warnings
            .iter()
            .rev()
            .filter(|w| (w.ts_ms / 1000).saturating_add(SHOWN) > now)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    const START: u64 = 1_700_000_000 / HOUR * HOUR;

    #[test]
    fn unusual_delegation_is_warned_about_before_the_limit() {
        let mut watch = Watch::default();
        let boss = SecretKey::generate().public();
        // A week of up to 2 tasks an hour, read-only.
        for day in 0..7 {
            let hour = START + day * 24 * HOUR;
            for at in [hour, hour + 60] {
                assert_eq!(watch.admitted(boss, "boss", at, Access::ReadOnly, 20), None);
            }
        }
        let now = START + 7 * 24 * HOUR - HOUR / 2;
        // Up to the floor of 10 an hour is never unusual.
        for task in 0..9 {
            assert_eq!(
                watch.admitted(boss, "boss", now + task, Access::ReadOnly, 20),
                None,
                "task {task}"
            );
        }
        let warning = watch
            .admitted(boss, "boss", now + 9, Access::ReadOnly, 20)
            .expect("the 10th task this hour is unusual");
        assert_eq!(
            warning.text,
            "boss delegated 10 tasks in the last hour; its usual is at most 2 an hour (its \
             limit is 20 an hour)"
        );
        // Once an hour at most.
        assert_eq!(
            watch.admitted(boss, "boss", now + 10, Access::ReadOnly, 20),
            None
        );
        assert_eq!(watch.recent(now + 10), [warning]);
        assert!(watch.recent(now + 10 + SHOWN).is_empty());

        // A lower limit: the warning comes with the last task it allows.
        let carol = SecretKey::generate().public();
        assert_eq!(
            watch.admitted(carol, "carol", now, Access::ReadOnly, 3),
            None
        );
        assert_eq!(
            watch.admitted(carol, "carol", now + 1, Access::ReadOnly, 3),
            None
        );
        assert!(
            watch
                .admitted(carol, "carol", now + 2, Access::ReadOnly, 3)
                .is_some()
        );

        // Access above what its earlier tasks used is unusual too.
        let dave = SecretKey::generate().public();
        for at in 0..3 {
            let earlier = START + at * 2 * HOUR;
            assert_eq!(
                watch.admitted(dave, "dave", earlier, Access::ReadOnly, 20),
                None
            );
        }
        let raised = watch
            .admitted(dave, "dave", now, Access::Full, 20)
            .expect("full access after read-only tasks is unusual");
        assert_eq!(
            raised.text,
            "dave delegated a task with full access; its earlier tasks used at most read-only"
        );
        assert_eq!(
            watch.admitted(dave, "dave", now + 1, Access::Full, 20),
            None
        );
    }
}
