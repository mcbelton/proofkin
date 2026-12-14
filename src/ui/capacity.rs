//! The boss's capacity reviews (#1114): every minute it looks at its peers' machines, and
//! once an hour at whether their tasks keep waiting. A machine under pressure, or a peer
//! whose tasks wait while its machine has room, gets a proposal for its limits with the
//! evidence (see [`crate::capacity::review`]); and a machine whose work folders moved gets one
//! look once its checks since measured the move, for a higher task budget if it freed
//! processors (#2268, see [`crate::capacity::after_moves`]). The boss applies a proposal itself
//! only with automatic limits on and within its owner's ranges; otherwise it goes to the peer
//! for its owner to apply. Each goes to the feed and the machine's card, until it no longer
//! applies: its change is in effect, the machine stayed under its floors and ceiling for an
//! hour since one that lowers a budget (#2408), or a day passed without it being proposed
//! again. The owner may dismiss it there; the boss then keeps the dismissal for a day,
//! across restarts, and doesn't propose that change for that machine again meanwhile without
//! new evidence (see [`crate::capacity::Dismissal`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State as Extract};
use axum::http::StatusCode;
use serde_json::{Value, json};

use super::{ApiError, AppState, internal};
use crate::agent::PeerInfo;
use crate::capacity::{
    DISMISSED_MS, Dismissal, Held, LimitProposal, LongCheck, Looks, Observed, Outcome,
};
use crate::check_history::{now_ms, runs_long};
use crate::protocol::{MachineBudgets, MachineSample, ResourceLimits};

const INTERVAL: Duration = Duration::from_secs(60);
const HOUR_MS: u64 = 3_600_000;
/// The longest a machine's card shows a proposal not made again since.
const SHOWN_MS: u64 = 24 * HOUR_MS;
/// The file in the profile's folder that keeps the owner's dismissals.
pub(super) const DISMISSALS_FILE: &str = "capacity-dismissals.json";
/// What a task's or check's progress says while it waits for the processor ceiling (see
/// [`crate::resources::Gauge::hold_with`]).
const PROCESSORS_WAIT: &str = "waiting for the processors: ";

/// What the reviews saw and proposed.
#[derive(Default)]
pub(super) struct Reviews {
    state: Mutex<State>,
    /// Where the owner's dismissals are kept across restarts; none: they aren't.
    path: Option<PathBuf>,
}

#[derive(Default)]
struct State {
    /// Each peer's looks since `looks_since`, for the hourly review.
    looks: BTreeMap<String, Looks>,
    looks_since: Option<u64>,
    /// When each peer last got a proposal: at most one an hour.
    proposed: BTreeMap<String, u64>,
    /// The latest proposal for each peer as its machine's card shows it, while it applies.
    shown: BTreeMap<String, Shown>,
    /// The moves of machines' work folders looked at, by machine and when it moved: each
    /// gets one look (#2268).
    moves: BTreeSet<(String, u64)>,
    /// When work of each peer was last seen held for the processor ceiling, in the last hour.
    held: BTreeMap<String, u64>,
    /// The changes the owner dismissed in the last day (#2408).
    dismissed: Vec<Dismissal>,
}

/// A proposal on its machine's card.
struct Shown {
    card: Card,
    limits: ResourceLimits,
    at_ms: u64,
    value: Value,
}

/// What a machine's card shows of a proposal besides what it says (#2408): its `id`, the same
/// for each of the machine's agents it goes to, the machine (its ID, never shown), those
/// `agents`, which of the machine's agents enforce a task budget and which run without one,
/// and whether it lowers the agent's own budget.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Card {
    id: String,
    machine: String,
    agents: Vec<String>,
    budgets: MachineBudgets,
    lowers: bool,
}

impl Reviews {
    /// The reviews, with the owner's dismissals kept at `path` (see [`DISMISSALS_FILE`]).
    pub(super) fn load(path: PathBuf) -> Self {
        let dismissed = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                eprintln!("the capacity proposals dismissed are forgotten: {e}");
                Vec::new()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                eprintln!("the capacity proposals dismissed are forgotten: {e}");
                Vec::new()
            }
        };
        Self {
            state: Mutex::new(State {
                dismissed,
                ..State::default()
            }),
            path: Some(path),
        }
    }

    /// The latest proposal for `peer` while it applies, as its machine's card shows it, or
    /// null.
    pub(super) fn shown(&self, peer: &str) -> Value {
        let state = self.state.lock().unwrap();
        state
            .shown
            .get(peer)
            .map_or(Value::Null, |shown| shown.value.clone())
    }

    /// Takes the proposals that no longer apply off their machines' cards (#2408): their change
    /// is in effect at their peer; they lower a budget, were made an hour ago or more and their
    /// machine stayed under its floors and ceiling since an hour, by its `history` (a calm
    /// machine is when a higher budget or a slot more still applies); or they were made a day
    /// ago or more. Whether any went.
    fn retire(
        &self,
        peers: &[PeerInfo],
        history: &BTreeMap<String, Vec<MachineSample>>,
        now: u64,
    ) -> bool {
        let mut state = self.state.lock().unwrap();
        let before = state.shown.len();
        state.shown.retain(|name, shown| {
            let peer = peers.iter().find(|peer| &peer.name == name);
            if peer.is_some_and(|peer| {
                crate::capacity::in_effect(&shown.limits, shown.card.lowers, peer)
            }) {
                return false;
            }
            let age = now.saturating_sub(shown.at_ms);
            if age >= SHOWN_MS {
                return false;
            }
            if !shown.card.lowers || age < HOUR_MS {
                return true;
            }
            let limits = peer
                .and_then(|peer| peer.machine.as_ref())
                .map(|machine| machine.limits)
                .unwrap_or_default();
            let samples = history
                .get(&shown.card.machine)
                .map_or(&[][..], Vec::as_slice);
            !crate::capacity::calm_hour(samples, &limits, now)
        });
        state.shown.len() != before
    }

    /// Notes the peers whose work is held for the processor ceiling `now`, and returns the
    /// work held in the last hour, each peer's latest.
    fn note_held(&self, peers: Vec<String>, now: u64) -> Vec<Held> {
        let mut state = self.state.lock().unwrap();
        for peer in peers {
            state.held.insert(peer, now);
        }
        state.held.retain(|_, at| now.saturating_sub(*at) < HOUR_MS);
        state
            .held
            .iter()
            .map(|(peer, at)| Held {
                peer: peer.clone(),
                at_ms: *at,
            })
            .collect()
    }

    /// The changes the owner dismissed in the day before `now`.
    fn dismissed(&self, now: u64) -> Vec<Dismissal> {
        let state = self.state.lock().unwrap();
        state
            .dismissed
            .iter()
            .filter(|dismissal| now.saturating_sub(dismissal.at_ms) < DISMISSED_MS)
            .cloned()
            .collect()
    }

    /// Dismisses the proposal `id` (#2408): takes it off its machine's card for each of its
    /// agents, and keeps that its owner dismissed its change for its machine `now`. How many
    /// agents' cards showed it; none: no proposal shown has that id.
    fn dismiss(&self, id: &str, now: u64) -> anyhow::Result<usize> {
        let mut state = self.state.lock().unwrap();
        let peers: Vec<String> = state
            .shown
            .iter()
            .filter(|(_, shown)| shown.card.id == id)
            .map(|(peer, _)| peer.clone())
            .collect();
        for peer in &peers {
            let Some(shown) = state.shown.remove(peer) else {
                continue;
            };
            let dismissal = Dismissal {
                machine: shown.card.machine,
                limits: shown.limits,
                at_ms: now,
            };
            state.dismissed.retain(|kept| {
                (kept.machine.as_str(), kept.limits)
                    != (dismissal.machine.as_str(), dismissal.limits)
            });
            state.dismissed.push(dismissal);
        }
        if peers.is_empty() {
            return Ok(0);
        }
        state
            .dismissed
            .retain(|kept| now.saturating_sub(kept.at_ms) < DISMISSED_MS);
        if let Some(path) = &self.path {
            let bytes = serde_json::to_vec_pretty(&state.dismissed)?;
            crate::store::write_atomic(path, &bytes)?;
        }
        Ok(peers.len())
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

    /// Shows `proposal` on its machine's card as `card` says, with what became of it.
    fn show(&self, proposal: &LimitProposal, outcome: &Outcome, card: Card, now: u64) {
        let mut shown = json!({
            "id": card.id,
            "peer": proposal.peer,
            "agents": card.agents,
            "enforcing": card.budgets.enforced,
            "without": card.budgets.without,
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
        state.shown.insert(
            proposal.peer.clone(),
            Shown {
                card,
                limits: proposal.limits,
                at_ms: now,
                value: shown,
            },
        );
    }
}

/// The cards of `proposals` made `now` (see [`Card`]): one id for each machine's change.
fn cards(proposals: &[LimitProposal], peers: &[PeerInfo], now: u64) -> Vec<Card> {
    let mut changes = Vec::new();
    proposals
        .iter()
        .map(|proposal| {
            let change = change_of(proposal, peers);
            let at = changes
                .iter()
                .position(|c| *c == change)
                .unwrap_or_else(|| {
                    changes.push(change);
                    changes.len() - 1
                });
            let agents = proposals
                .iter()
                .filter(|other| change_of(other, peers) == change)
                .map(|other| other.peer.clone())
                .collect();
            let peer = peers.iter().find(|peer| peer.name == proposal.peer);
            Card {
                id: format!("{now}-{at}"),
                machine: change.0.to_owned(),
                agents,
                budgets: peer
                    .and_then(|peer| peer.machine.as_ref())
                    .map(|machine| machine.budgets.clone())
                    .unwrap_or_default(),
                lowers: peer.is_some_and(|peer| crate::capacity::lowers(&proposal.limits, peer)),
            }
        })
        .collect()
}

/// The change `proposal` makes: its machine's ID (by its peer of `peers`), its limits and its
/// text, the same for each of the machine's agents it goes to.
fn change_of<'a>(
    proposal: &'a LimitProposal,
    peers: &'a [PeerInfo],
) -> (&'a str, ResourceLimits, &'a str) {
    let machine = peers
        .iter()
        .find(|peer| peer.name == proposal.peer)
        .and_then(|peer| peer.machine.as_ref())
        .map_or("", |machine| machine.id.as_str());
    (machine, proposal.limits, proposal.text.as_str())
}

/// Dismisses the capacity proposal `id` on its machine's card (#2408, see
/// [`Reviews::dismiss`]): `POST /api/capacity/proposals/{id}/dismiss`, without a body.
pub(super) async fn dismiss(
    Extract(s): Extract<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let agents = s.capacity.dismiss(&id, now_ms()).map_err(internal)?;
    if agents == 0 {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "That proposal is no longer shown." })),
        ));
    }
    s.broadcast_peers();
    Ok(Json(json!({ "dismissed": id, "agents": agents })))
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
    let held = s.capacity.note_held(held_now(s, &peers), now);
    let dismissed = s.capacity.dismissed(now);
    let (looks, hourly) = s.capacity.look(&peers, now);
    let mut changed = s.capacity.retire(&peers, &history, now);
    let observed = Observed {
        peers: &peers,
        history: &history,
        looks: &looks,
        long_checks: &long_checks,
        held: &held,
        dismissed: &dismissed,
        now_ms: now,
    };
    let mut proposals: Vec<(LimitProposal, Option<(String, u64)>)> =
        crate::capacity::review(&observed, hourly)
            .into_iter()
            .map(|proposal| (proposal, None))
            .collect();
    // A machine whose work folders moved gets one look once its checks since measured it
    // (#2268): a proposal for each of its agents whose own budget is lower, or nothing.
    for look in crate::capacity::after_moves(&observed) {
        if s.capacity.looked_at(&look.machine, look.at_ms) {
            continue;
        }
        if look.proposals.is_empty() {
            s.capacity.look_at(look.machine, look.at_ms);
            continue;
        }
        for proposal in look.proposals {
            proposals.push((proposal, Some((look.machine.clone(), look.at_ms))));
        }
    }
    let auto = s.profile_now().config.plan_auto_limits;
    let all: Vec<LimitProposal> = proposals.iter().map(|(p, _)| p.clone()).collect();
    let cards = cards(&all, &peers, now);
    for ((proposal, moved), card) in proposals.into_iter().zip(cards) {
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
        s.capacity.show(&proposal, &outcome, card, now);
        if let Some((machine, at_ms)) = moved {
            s.capacity.look_at(machine, at_ms);
        }
        changed = true;
    }
    if changed {
        s.broadcast_peers();
    }
}

/// The peers of `peers` whose task or check waits for the processor ceiling now, by the
/// steps' progress (a task names its peer by name or ID).
fn held_now(s: &AppState, peers: &[PeerInfo]) -> Vec<String> {
    let tasks = s.tasks.lock().unwrap();
    tasks
        .iter()
        .filter(|task| task.status == "running")
        .filter(|task| {
            task.progress
                .as_ref()
                .is_some_and(|progress| progress.text.contains(PROCESSORS_WAIT))
        })
        .filter_map(|task| {
            peers
                .iter()
                .find(|peer| peer.name == task.target || peer.id.to_string() == task.target)
                .map(|peer| peer.name.clone())
        })
        .collect()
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
    use crate::capacity::tests::{MACHINE, NOW, peer, sample};

    /// The card of a proposal to `agents` on [`MACHINE`].
    fn card(id: &str, agents: &[&str]) -> Card {
        Card {
            id: id.into(),
            machine: MACHINE.into(),
            agents: agents.iter().map(|&a| a.to_owned()).collect(),
            budgets: MachineBudgets::default(),
            lowers: true,
        }
    }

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
        reviews.show(&proposal, &offered, card("1-0", &["w1"]), now_ms());
        assert!(!reviews.due("w1", now_ms()), "one proposal an hour");
        let shown = reviews.shown("w1");
        assert_eq!(shown["status"], "offered");
        assert_eq!(shown["why"], "automatic limits are off");
        assert_eq!(shown["changed"], json!(["tasks on this machine 3"]));
        assert!(reviews.shown("w2").is_null());
    }

    /// #2408: reader runs without a task budget, office enforces 1. The budget of 1 proposed to
    /// reader shows on the card, named, with who enforces what, while its machine is under
    /// pressure, an hour on too. It leaves the card once reader enforces it. Another, shown
    /// while its machine has since stayed under its floors and ceiling, leaves once that
    /// lasted an hour.
    #[test]
    fn a_shown_proposal_leaves_the_card_once_its_budget_is_in_effect() {
        let on = |reader: Option<u32>| {
            let mut peers = [peer("office", 2, 1, 0), peer("reader", 2, 1, 0)];
            peers[1].machine.as_mut().unwrap().task_budget = reader;
            peers[0].machine.as_mut().unwrap().task_budget = Some(1);
            crate::machine_link::merge(&mut peers, None);
            peers
        };
        let peers = on(None);
        let proposal = LimitProposal {
            peer: "reader".into(),
            limits: ResourceLimits {
                machine_tasks: Some(1),
                ..ResourceLimits::default()
            },
            text: "suggest a machine task budget of 1 for reader, which runs without one".into(),
            evidence: Vec::new(),
        };
        let cards = cards(std::slice::from_ref(&proposal), &peers, NOW);
        assert_eq!(cards.len(), 1);
        let shown_card = cards[0].clone();
        assert_eq!(shown_card.id, format!("{NOW}-0"));
        assert_eq!(shown_card.agents, ["reader"]);
        assert!(shown_card.lowers);
        let offered = Outcome::Offered {
            why: "automatic limits are off".into(),
        };
        let reviews = Reviews::default();
        reviews.show(&proposal, &offered, shown_card, NOW);
        let shown = reviews.shown("reader");
        assert_eq!(shown["id"], format!("{NOW}-0"));
        assert_eq!(shown["agents"], json!(["reader"]));
        assert_eq!(shown["enforcing"], json!({ "office": 1 }));
        assert_eq!(shown["without"], json!(["reader"]));

        // Memory short a minute ago: it still applies, an hour on too.
        let later = NOW + HOUR_MS;
        let short = |at: u64| {
            let mut sample = sample(0, 1, 2, 1);
            sample.at_ms = at - 60_000;
            BTreeMap::from([(MACHINE.to_owned(), vec![sample])])
        };
        assert!(!reviews.retire(&peers, &short(later), later));
        assert!(!reviews.shown("reader").is_null());
        // Reader enforces a budget of 1 now: it leaves the card.
        let applied = on(Some(1));
        assert!(reviews.retire(&applied, &short(later), later));
        assert!(reviews.shown("reader").is_null());

        // A calm machine: shown still within the hour, gone once it stayed calm an hour.
        reviews.show(&proposal, &offered, cards[0].clone(), NOW);
        let calm = |at: u64| {
            let mut sample = sample(0, 8, 1, 0);
            sample.at_ms = at - 60_000;
            BTreeMap::from([(MACHINE.to_owned(), vec![sample])])
        };
        assert!(!reviews.retire(&peers, &calm(NOW + 60_000), NOW + 60_000));
        assert!(!reviews.retire(&peers, &short(later), later));
        assert!(reviews.retire(&peers, &calm(later), later));
        assert!(reviews.shown("reader").is_null());
    }

    /// #2408: a higher budget proposed after a move, which the boss proposes once, stays on
    /// the card while its machine stays calm, an hour on and more, as calm is when it applies;
    /// it leaves once it is in effect, or after a day.
    #[test]
    fn a_higher_budget_stays_on_a_calm_machines_card_until_in_effect_or_a_day_on() {
        let peers = [peer("w1", 2, 1, 0)];
        let proposal = LimitProposal {
            peer: "w1".into(),
            limits: ResourceLimits {
                machine_tasks: Some(6),
                ..ResourceLimits::default()
            },
            text: "suggest a machine task budget of 6".into(),
            evidence: Vec::new(),
        };
        let raise = cards(std::slice::from_ref(&proposal), &peers, NOW).remove(0);
        assert!(!raise.lowers, "w1 enforces 4");
        let offered = Outcome::Offered {
            why: "automatic limits are off".into(),
        };
        let calm = |at: u64| {
            let mut sample = sample(0, 8, 1, 0);
            sample.at_ms = at - 60_000;
            BTreeMap::from([(MACHINE.to_owned(), vec![sample])])
        };
        let reviews = Reviews::default();
        reviews.show(&proposal, &offered, raise.clone(), NOW);
        let later = NOW + 2 * HOUR_MS;
        assert!(!reviews.retire(&peers, &calm(later), later));
        assert!(!reviews.shown("w1").is_null());
        let day = NOW + SHOWN_MS;
        assert!(reviews.retire(&peers, &calm(day), day));
        assert!(reviews.shown("w1").is_null());

        reviews.show(&proposal, &offered, raise, NOW);
        let mut applied = peers.clone();
        applied[0].machine.as_mut().unwrap().task_budget = Some(6);
        assert!(reviews.retire(&applied, &calm(later), later));
        assert!(reviews.shown("w1").is_null());
    }

    /// #2408: dismissing a proposal takes it off the card for each of its agents, and the boss
    /// keeps the dismissal of its change for its machine across a restart, for a day. An id no
    /// card shows dismisses nothing.
    #[test]
    fn a_dismissed_proposal_leaves_each_of_its_agents_cards_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DISMISSALS_FILE);
        let reviews = Reviews::load(path.clone());
        let limits = ResourceLimits {
            machine_tasks: Some(2),
            ..ResourceLimits::default()
        };
        let offered = Outcome::Offered {
            why: "automatic limits are off".into(),
        };
        for name in ["w1", "w2"] {
            let proposal = LimitProposal {
                peer: name.into(),
                limits,
                text: "suggest a machine task budget of 2".into(),
                evidence: Vec::new(),
            };
            reviews.show(&proposal, &offered, card("7-0", &["w1", "w2"]), NOW);
        }
        assert_eq!(reviews.dismiss("7-1", NOW).unwrap(), 0);
        assert!(!path.exists());
        assert_eq!(reviews.dismiss("7-0", NOW + 1).unwrap(), 2);
        assert!(reviews.shown("w1").is_null() && reviews.shown("w2").is_null());
        let kept = Dismissal {
            machine: MACHINE.into(),
            limits,
            at_ms: NOW + 1,
        };
        assert_eq!(reviews.dismissed(NOW + 2), std::slice::from_ref(&kept));
        let restarted = Reviews::load(path);
        assert_eq!(restarted.dismissed(NOW + 2), [kept]);
        assert!(restarted.dismissed(NOW + 1 + DISMISSED_MS).is_empty());
    }
}
