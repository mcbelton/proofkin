//! The boss's capacity reviews (#1114): every minute it looks at its peers' machines, and
//! once an hour at whether their tasks keep waiting. A machine under pressure, or a peer
//! whose tasks wait while its machine has room, gets a proposal for its limits with the
//! evidence (see [`crate::capacity::review`]); and a machine whose work folders moved gets one
//! look once its checks since measured the move, for a higher task budget if it freed
//! processors (#2268, see [`crate::capacity::after_moves`]). The boss applies a proposal itself
//! only with automatic limits on and within its owner's ranges; otherwise it goes to the peer
//! for its owner to apply. Each goes to the feed and the machine's card.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::AppState;
use crate::agent::PeerInfo;
use crate::capacity::{LimitProposal, LongCheck, Looks, Observed, Outcome};
use crate::check_history::{now_ms, runs_long};

const INTERVAL: Duration = Duration::from_secs(60);
const HOUR_MS: u64 = 3_600_000;
/// How long a machine's card shows its latest proposal.
const SHOWN_MS: u64 = 24 * HOUR_MS;

/// What the reviews saw and proposed.
#[derive(Default)]
pub(super) struct Reviews {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Each peer's looks since `looks_since`, for the hourly review.
    looks: BTreeMap<String, Looks>,
    looks_since: Option<u64>,
    /// When each peer last got a proposal: at most one an hour.
    proposed: BTreeMap<String, u64>,
    /// The latest proposal for each peer as its machine's card shows it.
    shown: BTreeMap<String, (u64, Value)>,
    /// The moves of machines' work folders looked at, by machine and when it moved: each
    /// gets one look (#2268).
    moves: BTreeSet<(String, u64)>,
}

impl Reviews {
    /// The latest proposal for `peer` in the last day, as its machine's card shows it, or
    /// null.
    pub(super) fn shown(&self, peer: &str) -> Value {
        let state = self.state.lock().unwrap();
        match state.shown.get(peer) {
            Some((at, shown)) if now_ms().saturating_sub(*at) < SHOWN_MS => shown.clone(),
            _ => Value::Null,
        }
    }

    /// Counts a look at each peer with a load, and returns the looks and whether the hourly
    /// review is due (then the count starts again).
    fn look(&self, peers: &[PeerInfo], now: u64) -> (BTreeMap<String, Looks>, bool) {
        let mut state = self.state.lock().unwrap();
        let since = *state.looks_since.get_or_insert(now);
        for peer in peers {
            if let Some(load) = peer.load {
                let looks = state.looks.entry(peer.name.clone()).or_default();
                looks.looks += 1;
                if load.queued > 0 {
                    looks.queued += 1;
                }
            }
        }
        let looks = state.looks.clone();
        let hourly = now.saturating_sub(since) >= HOUR_MS;
        if hourly {
            state.looks.clear();
            state.looks_since = Some(now);
        }
        (looks, hourly)
    }

    fn due(&self, peer: &str, now: u64) -> bool {
        let state = self.state.lock().unwrap();
        state
            .proposed
            .get(peer)
            .is_none_or(|&at| now.saturating_sub(at) >= HOUR_MS)
    }

    /// Whether the move of `machine`'s work folders at `at_ms` was looked at already.
    fn looked_at(&self, machine: &str, at_ms: u64) -> bool {
        let state = self.state.lock().unwrap();
        state.moves.contains(&(machine.to_owned(), at_ms))
    }

    fn look_at(&self, machine: String, at_ms: u64) {
        self.state.lock().unwrap().moves.insert((machine, at_ms));
    }

    fn show(&self, proposal: &LimitProposal, outcome: &Outcome, now: u64) {
        let mut shown = json!({
            "peer": proposal.peer,
            "text": proposal.text,
            "evidence": proposal.evidence,
            "changed": proposal.limits.changed(),
            "at_ms": now,
        });
        if let (Some(shown), Ok(Value::Object(outcome))) =
            (shown.as_object_mut(), serde_json::to_value(outcome))
        {
            shown.extend(outcome);
        }
        let mut state = self.state.lock().unwrap();
        state.proposed.insert(proposal.peer.clone(), now);
        state.shown.insert(proposal.peer.clone(), (now, shown));
    }
}

/// Reviews the peers' capacity every minute while the agent runs. A digital worker doesn't:
/// its owner's boss does.
pub(super) fn watch(s: &AppState) {
    if s.info.profile.config.owner.is_some() {
        return;
    }
    let shared = Arc::downgrade(s);
    let agent = s.agent.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = agent.wait_stopped() => return,
                () = tokio::time::sleep(INTERVAL) => {}
            }
            let Some(s) = shared.upgrade() else { return };
            review(&s).await;
        }
    });
}

async fn review(s: &AppState) {
    let now = now_ms();
    let peers = s.agent.peers();
    let history = s.agent.machine_history();
    let long_checks = long_checks(s, now);
    let (looks, hourly) = s.capacity.look(&peers, now);
    let observed = Observed {
        peers: &peers,
        history: &history,
        looks: &looks,
        long_checks: &long_checks,
        now_ms: now,
    };
    let mut proposals: Vec<(LimitProposal, Option<(String, u64)>)> =
        crate::capacity::review(&observed, hourly)
            .into_iter()
            .map(|proposal| (proposal, None))
            .collect();
    // A machine whose work folders moved gets one look once its checks since measured it
    // (#2268): a proposal, or nothing.
    for look in crate::capacity::after_moves(&observed) {
        if s.capacity.looked_at(&look.machine, look.at_ms) {
            continue;
        }
        match look.proposal {
            Some(proposal) => proposals.push((proposal, Some((look.machine, look.at_ms)))),
            None => s.capacity.look_at(look.machine, look.at_ms),
        }
    }
    let auto = s.profile_now().config.plan_auto_limits;
    let mut changed = false;
    for (proposal, moved) in proposals {
        if !s.capacity.due(&proposal.peer, now) {
            continue;
        }
        let outcome = crate::capacity::act(&s.agent, &proposal, auto).await;
        let text = feed_text(&proposal, &outcome);
        if outcome == Outcome::Applied {
            s.system("info", text);
        } else {
            s.system("warn", text.clone());
            // The session keeping watch hears it too (#1814).
            super::develop::follow::feed_warned(
                s,
                crate::develop::EventKind::Capacity,
                &text,
                None,
            );
        }
        s.capacity.show(&proposal, &outcome, now);
        if let Some((machine, at_ms)) = moved {
            s.capacity.look_at(machine, at_ms);
        }
        changed = true;
    }
    if changed {
        s.broadcast_peers();
    }
}

/// The checks running now past twice their usual time, from the steps' progress.
fn long_checks(s: &AppState, now: u64) -> Vec<LongCheck> {
    let tasks = s.tasks.lock().unwrap();
    tasks
        .iter()
        .filter(|task| task.status == "running")
        .filter_map(|task| {
            let progress = task.progress.as_ref()?;
            let usual = progress.usual.as_ref()?;
            let elapsed = now.saturating_sub(progress.since_ms?);
            runs_long(elapsed, usual.millis).then(|| LongCheck {
                peer: usual.peer.clone(),
                check: usual.check.clone(),
                elapsed_ms: elapsed,
                usual_ms: usual.millis,
            })
        })
        .collect()
}

/// The feed's line for a proposal: what the boss saw and suggests, what became of it, and
/// the evidence.
fn feed_text(proposal: &LimitProposal, outcome: &Outcome) -> String {
    let done = match outcome {
        Outcome::Applied => format!("Applied to {} within its owner's ranges", proposal.peer),
        Outcome::Offered { why } => format!(
            "Sent to {} for its owner to apply on its own page ({why})",
            proposal.peer
        ),
        Outcome::Kept { why } => format!("Not applied ({why})"),
    };
    format!(
        "Capacity: {}. {done}. Evidence: {}",
        proposal.text,
        proposal.evidence.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ResourceLimits;

    #[test]
    fn the_feed_says_what_the_boss_saw_what_became_of_it_and_the_evidence() {
        let proposal = LimitProposal {
            peer: "w1".into(),
            limits: ResourceLimits {
                machine_tasks: Some(3),
                ..ResourceLimits::default()
            },
            text: "w1's machine: memory went under 2 GiB 4 times in the last hour; suggest a \
                   machine task budget of 3"
                .into(),
            evidence: vec!["memory went under 2 GiB 4 times in the last hour".into()],
        };
        let offered = Outcome::Offered {
            why: "automatic limits are off".into(),
        };
        assert_eq!(
            feed_text(&proposal, &offered),
            "Capacity: w1's machine: memory went under 2 GiB 4 times in the last hour; suggest \
             a machine task budget of 3. Sent to w1 for its owner to apply on its own page \
             (automatic limits are off). Evidence: memory went under 2 GiB 4 times in the last \
             hour"
        );
        let reviews = Reviews::default();
        assert!(reviews.due("w1", 10));
        reviews.show(&proposal, &offered, now_ms());
        assert!(!reviews.due("w1", now_ms()), "one proposal an hour");
        let shown = reviews.shown("w1");
        assert_eq!(shown["status"], "offered");
        assert_eq!(shown["why"], "automatic limits are off");
        assert_eq!(shown["changed"], json!(["tasks on this machine 3"]));
        assert!(reviews.shown("w2").is_null());
    }
}
