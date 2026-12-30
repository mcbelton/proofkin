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
//! new evidence (see [`crate::capacity::Dismissal`]). Or the owner applies it there (#4450, see
//! [`apply`]): one request sets its limits on each of the machine's agents that lets the boss,
//! and the card says for a day how that ended at each.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State as Extract};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ApiError, AppState, bad_request, internal};
use crate::agent::{Agent, LimitsRefused, LimitsUnanswered, PeerInfo};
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
    /// Held while a proposal is applied, so that applying it twice asks each agent once, and
    /// by the minute's review, so that it doesn't take a proposal off the card, or replace it,
    /// before the card says how applying it ended.
    applying: tokio::sync::Mutex<()>,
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
    /// When each peer last got a proposal of each kind, kept once `shown` no longer has it: an
    /// older one doesn't apply again when the newer one is in effect.
    latest: BTreeMap<(String, Kind), u64>,
    /// The moves of machines' work folders looked at, by machine and when it moved: each
    /// gets one look (#2268).
    moves: BTreeSet<(String, u64)>,
    /// When work of each peer was last seen held for the processor ceiling, in the last hour.
    held: BTreeMap<String, u64>,
    /// The changes the owner dismissed in the last day (#2408).
    dismissed: Vec<Dismissal>,
}

/// The machine a proposal is for, and whether it sets its task budget and its agent's slots.
type Kind = (String, bool, bool);

/// A proposal on its machine's card.
#[derive(Clone)]
struct Shown {
    card: Card,
    limits: ResourceLimits,
    at_ms: u64,
    value: Value,
    /// How the owner's last Apply… ended at each agent it asked (#4450), and when one last took
    /// the limits.
    results: BTreeMap<String, Target>,
    applied_at_ms: Option<u64>,
    /// Why Apply… no longer asks the agents left, once one took the limits (see
    /// [`State::late`]).
    late: Option<&'static str>,
}

/// One of the agents a proposal goes to, for its owner to apply it (#4450): where it stands,
/// `why` its limits aren't set there, and the `command` that sets them on its own machine when
/// the boss can't.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Target {
    agent: String,
    status: Standing,
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Standing {
    /// Apply… asks it.
    Ready,
    /// It isn't connected.
    Offline,
    /// It reports another machine than the proposal's, or none yet.
    Elsewhere,
    /// It doesn't let the boss change its limits, so it is sent nothing.
    NotAllowed,
    /// It has the proposal's limits, or is past them, without Apply….
    InEffect,
    /// It took the limits from Apply….
    Applied,
    /// It refused them, in its own words.
    Refused,
    /// It didn't say whether it took them.
    NoAnswer,
}

impl Standing {
    /// Whether Apply… asks an agent that stands so.
    fn asked(self) -> bool {
        matches!(self, Self::Ready | Self::Refused | Self::NoAnswer)
    }
}

impl State {
    /// Why the proposal `shown` no longer applies `now` at the agents left to ask, once another
    /// took it: its card stays for a day to say so, but what it saw may be over by then. None
    /// while it applies at one of them, or none is left.
    fn late(
        &self,
        shown: &Shown,
        peers: &[PeerInfo],
        history: &BTreeMap<String, Vec<MachineSample>>,
        now: u64,
    ) -> Option<&'static str> {
        shown.applied_at_ms?;
        let mut late = None;
        for agent in &shown.card.agents {
            if !shown.target(agent, peers).status.asked() {
                continue;
            }
            let own = self.shown.get(agent);
            let own = own.filter(|own| own.card.id == shown.card.id);
            let peer = peers.iter().find(|peer| &peer.name == agent);
            late = Some(own.unwrap_or(shown).outdated(peer, history, now)?);
        }
        late
    }
}

impl Shown {
    /// How `agent` stands now, by `peers`: what Apply… would do there, or did. One that didn't
    /// answer stands so while it is away, or hasn't said which machine it runs on: it was asked.
    fn target(&self, agent: &str, peers: &[PeerInfo]) -> Target {
        let result = self.results.get(agent);
        if let Some(applied) = result.filter(|result| result.status == Standing::Applied) {
            return applied.clone();
        }
        let live = self.live(agent, peers);
        let away = peers
            .iter()
            .find(|peer| peer.name == agent)
            .is_none_or(|peer| peer.machine.is_none());
        match result {
            Some(result)
                if live.status == Standing::Ready
                    || (away && result.status == Standing::NoAnswer) =>
            {
                result.clone()
            }
            _ => live,
        }
    }

    fn live(&self, agent: &str, peers: &[PeerInfo]) -> Target {
        let Some(peer) = peers.iter().find(|peer| peer.name == agent) else {
            let why = format!("{agent} is not connected");
            return self.stands(agent, Standing::Offline, Some(why));
        };
        match &peer.machine {
            Some(machine) if machine.id == self.card.machine => {}
            Some(_) => {
                let why = format!("{agent} runs on another machine now");
                return self.stands(agent, Standing::Elsewhere, Some(why));
            }
            None => {
                let why = format!("{agent} hasn't said which machine it runs on yet");
                return self.stands(agent, Standing::Elsewhere, Some(why));
            }
        }
        if crate::capacity::in_effect(&self.limits, self.card.lowers, peer) {
            return self.stands(agent, Standing::InEffect, None);
        }
        if !crate::capacity::may_set_limits(peer) {
            let why = crate::capacity::not_allowed(agent);
            return self.stands(agent, Standing::NotAllowed, Some(why));
        }
        self.stands(agent, Standing::Ready, None)
    }

    fn stands(&self, agent: &str, status: Standing, why: Option<String>) -> Target {
        let command = matches!(
            status,
            Standing::NotAllowed | Standing::Refused | Standing::NoAnswer
        )
        .then(|| crate::capacity::limits_command(&self.limits));
        Target {
            agent: agent.to_owned(),
            status,
            why,
            command,
        }
    }

    fn targets(&self, peers: &[PeerInfo]) -> Vec<Target> {
        let agents = self.card.agents.iter();
        agents.map(|agent| self.target(agent, peers)).collect()
    }

    /// Why the proposal for `peer` no longer applies `now`, if it doesn't (see
    /// [`Reviews::retire`]).
    fn over(
        &self,
        peer: Option<&PeerInfo>,
        history: &BTreeMap<String, Vec<MachineSample>>,
        now: u64,
    ) -> Option<&'static str> {
        if let Some(applied) = self.applied_at_ms {
            return (now.saturating_sub(applied) >= SHOWN_MS)
                .then_some("it was applied a day ago or more");
        }
        self.outdated(peer, history, now)
    }

    /// Why the proposal for `peer` no longer applies `now`, if it doesn't, whether or not an
    /// agent took it.
    fn outdated(
        &self,
        peer: Option<&PeerInfo>,
        history: &BTreeMap<String, Vec<MachineSample>>,
        now: u64,
    ) -> Option<&'static str> {
        if peer.is_some_and(|peer| crate::capacity::in_effect(&self.limits, self.card.lowers, peer))
        {
            return Some("its change is in effect already");
        }
        let age = now.saturating_sub(self.at_ms);
        if age >= SHOWN_MS {
            return Some("it was made a day ago or more");
        }
        if !self.card.lowers || age < HOUR_MS {
            return None;
        }
        let limits = peer
            .and_then(|peer| peer.machine.as_ref())
            .map(|machine| machine.limits)
            .unwrap_or_default();
        let samples = history
            .get(&self.card.machine)
            .map_or(&[][..], Vec::as_slice);
        crate::capacity::calm_hour(samples, &limits, now)
            .then_some("its machine stayed under its floors and ceiling for the last hour")
    }

    /// The same for each proposal of the same limits, whatever their values, for its machine.
    fn kind(&self) -> Kind {
        (
            self.card.machine.clone(),
            self.limits.machine_tasks.is_some(),
            self.limits.tasks.is_some(),
        )
    }
}

/// What a machine's card shows of a proposal besides what it says (#2408): its `id`, the same
/// for each of the machine's agents it goes to, the machine (its ID, by which the page keeps it
/// off the card of one an agent moved to), those `agents`, which of the machine's agents enforce
/// a task budget and which run without one, and whether it lowers the agent's own budget.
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
            applying: tokio::sync::Mutex::default(),
        }
    }

    /// The latest proposal for `peer` while it applies, as its machine's card shows it, or
    /// null. By the current `peers`, its `targets` say where each of its agents stands, before
    /// Apply… and after (#4450), and `out_of_date` why it no longer asks those left.
    pub(super) fn shown(&self, peer: &str, peers: &[PeerInfo]) -> Value {
        let state = self.state.lock().unwrap();
        let Some(shown) = state.shown.get(peer) else {
            return Value::Null;
        };
        let mut value = shown.value.clone();
        value["targets"] = json!(shown.targets(peers));
        value["applied_at_ms"] = json!(shown.applied_at_ms);
        value["out_of_date"] = json!(shown.late);
        value
    }

    /// The proposal `id` to apply `now`, or why it can't be: no card shows it (dismissed, or
    /// gone), or it is out of date, as it no longer applies at any agent that shows it, or at any
    /// left once one took it, or a newer one for its machine replaced it at one of its agents,
    /// whether or not a card still shows the newer one.
    fn to_apply(
        &self,
        id: &str,
        peers: &[PeerInfo],
        history: &BTreeMap<String, Vec<MachineSample>>,
        now: u64,
    ) -> Result<Shown, ApiError> {
        let state = self.state.lock().unwrap();
        let mut found = None;
        let mut over = None;
        for (name, shown) in state.shown.iter().filter(|(_, s)| s.card.id == id) {
            let peer = peers.iter().find(|peer| &peer.name == name);
            match shown.over(peer, history, now) {
                Some(why) => over = Some(why),
                None => found = Some(shown),
            }
        }
        let shown = match (found, over) {
            (Some(shown), _) => shown,
            (None, Some(why)) => return Err(out_of_date(why)),
            (None, None) => return Err(not_shown()),
        };
        let replaced = shown.card.agents.iter().any(|agent| {
            state
                .latest
                .get(&(agent.clone(), shown.kind()))
                .is_some_and(|&latest| latest > shown.at_ms)
        });
        if replaced {
            return Err(out_of_date("a newer one for its machine replaced it"));
        }
        if let Some(why) = state.late(shown, peers, history, now) {
            return Err(out_of_date(why));
        }
        Ok(shown.clone())
    }

    /// Keeps how applying `applied` ended at each of its agents, for the cards that still show
    /// it, and takes an older proposal for the same limits off the cards of those that took it.
    /// When an agent last took it, if one did.
    fn note_applied(&self, applied: &Shown, targets: &[Target], now: u64) -> Option<u64> {
        let took: BTreeSet<&str> = targets
            .iter()
            .filter(|target| target.status == Standing::Applied)
            .map(|target| target.agent.as_str())
            .filter(|agent| {
                let before = applied.results.get(*agent);
                before.is_none_or(|before| before.status != Standing::Applied)
            })
            .collect();
        let applied_at_ms = if took.is_empty() {
            applied.applied_at_ms
        } else {
            Some(now)
        };
        let results: BTreeMap<String, Target> = targets
            .iter()
            .filter(|target| {
                matches!(
                    target.status,
                    Standing::Applied | Standing::Refused | Standing::NoAnswer
                )
            })
            .map(|target| (target.agent.clone(), target.clone()))
            .collect();
        let mut state = self.state.lock().unwrap();
        state.shown.retain(|name, shown| {
            if shown.card.id == applied.card.id {
                shown.results = results.clone();
                shown.applied_at_ms = applied_at_ms;
                shown.late = None;
                return true;
            }
            !(took.contains(name.as_str())
                && shown.at_ms <= applied.at_ms
                && shown.kind() == applied.kind())
        });
        applied_at_ms
    }

    /// Takes the proposals that no longer apply off their machines' cards (#2408): their change
    /// is in effect at their peer; they lower a budget, were made an hour ago or more and their
    /// machine stayed under its floors and ceiling since an hour, by its `history` (a calm
    /// machine is when a higher budget or a slot more still applies); or they were made a day
    /// ago or more. One the owner applied stays for a day since, to say so (#4450), and notes
    /// when it no longer applies at the agents left. Whether any card changed.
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
            shown.over(peer, history, now).is_none()
        });
        let mut changed = state.shown.len() != before;
        let late: Vec<_> = state
            .shown
            .values()
            .map(|shown| state.late(shown, peers, history, now))
            .collect();
        for (shown, late) in state.shown.values_mut().zip(late) {
            changed |= shown.late != late;
            shown.late = late;
        }
        changed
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
            "machine_id": card.machine,
            "agents": card.agents,
            "enforcing": card.budgets.enforced,
            "without": card.budgets.without,
            "text": proposal.text,
            "evidence": proposal.evidence,
            "changed": proposal.limits.changed(),
            "limits": proposal.limits,
            "at_ms": now,
        });
        if let (Some(shown), Ok(Value::Object(outcome))) =
            (shown.as_object_mut(), serde_json::to_value(outcome))
        {
            shown.extend(outcome);
        }
        let mut state = self.state.lock().unwrap();
        state.proposed.insert(proposal.peer.clone(), now);
        let shown = Shown {
            card,
            limits: proposal.limits,
            at_ms: now,
            value: shown,
            results: BTreeMap::new(),
            applied_at_ms: None,
            late: None,
        };
        let kind = shown.kind();
        state.latest.insert((proposal.peer.clone(), kind), now);
        state.shown.insert(proposal.peer.clone(), shown);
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
        return Err(not_shown());
    }
    s.broadcast_peers();
    Ok(Json(json!({ "dismissed": id, "agents": agents })))
}

fn not_shown() -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "That proposal is no longer shown." })),
    )
}

fn out_of_date(why: &str) -> ApiError {
    let error = format!("That proposal is out of date: {why}. No agent's limits were changed.");
    (StatusCode::CONFLICT, Json(json!({ "error": error })))
}

/// The agents the owner confirmed a proposal for, in the page's dialog.
#[derive(Deserialize)]
struct Confirmed {
    agents: BTreeSet<String>,
}

/// Sets the limits of the capacity proposal `id` on each of its machine's agents it goes to
/// (#4450): `POST /api/capacity/proposals/{id}/apply`, without a body, or with `{ agents }` on
/// those of them only. It asks each agent as Machine limits… does, and answers how it ended at
/// each: `{ id, applied_at_ms, targets }`, with the `targets` the card shows. An agent that
/// took it already isn't asked again.
pub(super) async fn apply(
    Extract(s): Extract<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let confirmed = if body.is_empty() {
        None
    } else {
        let confirmed: Confirmed = serde_json::from_slice(&body).map_err(bad_request)?;
        Some(confirmed.agents)
    };
    // To its end even if the page goes away, so that the card says how it ended.
    tokio::spawn(apply_to_agents(s, id, confirmed))
        .await
        .map_err(internal)?
}

/// Applies the proposal `id` to its agents, or only to those `confirmed`: another, such as one
/// that connected since the owner was asked, is left as it stands.
async fn apply_to_agents(
    s: AppState,
    id: String,
    confirmed: Option<BTreeSet<String>>,
) -> Result<Json<Value>, ApiError> {
    let _one = s.capacity.applying.lock().await;
    let peers = s.agent.peers();
    let history = s.agent.machine_history();
    let shown = s.capacity.to_apply(&id, &peers, &history, now_ms())?;
    let (agent, shown, peers) = (&s.agent, &shown, &peers);
    let asked = shown.card.agents.iter().map(|name| {
        let left_out = confirmed.as_ref().is_some_and(|c| !c.contains(name));
        async move {
            if left_out {
                shown.target(name, peers)
            } else {
                ask(agent, shown, name, peers).await
            }
        }
    });
    let targets = futures_util::future::join_all(asked).await;
    let applied_at_ms = s.capacity.note_applied(shown, &targets, now_ms());
    s.broadcast_peers();
    Ok(Json(json!({
        "id": id,
        "applied_at_ms": applied_at_ms,
        "targets": targets,
    })))
}

/// Asks agent `name` to take the limits of `shown`, unless by `peers` it has them, can't be
/// asked or doesn't let this agent; and how that ended.
async fn ask(agent: &Agent, shown: &Shown, name: &str, peers: &[PeerInfo]) -> Target {
    let target = shown.target(name, peers);
    if !target.status.asked() || shown.live(name, peers).status != Standing::Ready {
        return target;
    }
    let Some(peer) = peers.iter().find(|peer| peer.name == name) else {
        return target;
    };
    let error = match super::settings::set_peer_limits(agent, peer.id, shown.limits, false).await {
        Ok(_) => return shown.stands(name, Standing::Applied, None),
        Err(error) => error,
    };
    let why = Some(error.to_string());
    if error.is::<LimitsRefused>() {
        return shown.stands(name, Standing::Refused, why);
    }
    // It may have taken the limits without its answer arriving, also when it went away since.
    if error.is::<LimitsUnanswered>() {
        return shown.stands(name, Standing::NoAnswer, why);
    }
    // Nothing was sent: it stands as it does now.
    let mut target = shown.target(name, &agent.peers());
    target.why = target.why.or(why);
    target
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
    let _one = s.capacity.applying.lock().await;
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
    use std::path::Path;

    use super::*;
    use crate::agent::{AgentConfig, Network};
    use crate::capacity::tests::{MACHINE, NOW, peer, sample};
    use crate::profile::Profile;
    use crate::protocol::ControlScope;
    use crate::ui::develop::tests::trusted;
    use crate::ui::images::tests::{Boss, boss};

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
        let shown = reviews.shown("w1", &[]);
        assert_eq!(shown["status"], "offered");
        assert_eq!(shown["why"], "automatic limits are off");
        assert_eq!(shown["changed"], json!(["tasks on this machine 3"]));
        assert!(reviews.shown("w2", &[]).is_null());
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
        let shown = reviews.shown("reader", &[]);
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
        assert!(!reviews.shown("reader", &[]).is_null());
        // Reader enforces a budget of 1 now: it leaves the card.
        let applied = on(Some(1));
        assert!(reviews.retire(&applied, &short(later), later));
        assert!(reviews.shown("reader", &[]).is_null());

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
        assert!(reviews.shown("reader", &[]).is_null());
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
        assert!(!reviews.shown("w1", &[]).is_null());
        let day = NOW + SHOWN_MS;
        assert!(reviews.retire(&peers, &calm(day), day));
        assert!(reviews.shown("w1", &[]).is_null());

        reviews.show(&proposal, &offered, raise, NOW);
        let mut applied = peers.clone();
        applied[0].machine.as_mut().unwrap().task_budget = Some(6);
        assert!(reviews.retire(&applied, &calm(later), later));
        assert!(reviews.shown("w1", &[]).is_null());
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
        assert!(reviews.shown("w1", &[]).is_null() && reviews.shown("w2", &[]).is_null());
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

    fn budget(tasks: u32) -> ResourceLimits {
        ResourceLimits {
            machine_tasks: Some(tasks),
            ..ResourceLimits::default()
        }
    }

    fn propose(agent: &str, limits: ResourceLimits) -> LimitProposal {
        LimitProposal {
            peer: agent.into(),
            limits,
            text: "suggest a lower machine task budget".into(),
            evidence: Vec::new(),
        }
    }

    fn offered() -> Outcome {
        Outcome::Offered {
            why: "automatic limits are off".into(),
        }
    }

    /// The `status` of each of `targets`, by its agent.
    fn standings(targets: &Value) -> BTreeMap<String, String> {
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        let targets = targets.as_array().unwrap().iter();
        targets
            .map(|target| (text(&target["agent"]), text(&target["status"])))
            .collect()
    }

    /// An agent on a machine of its own temporary Proofkin home, with a profile there, that lets
    /// the boss control it as its grant says.
    struct Worker {
        agent: Agent,
        profile: Profile,
        _events: tokio::sync::mpsc::UnboundedReceiver<crate::agent::Event>,
    }

    impl Worker {
        /// The task budget it has, by its profile.
        fn budget(&self) -> Option<u32> {
            let config = self.profile.reload().unwrap().config;
            config.effective_limits().machine_tasks
        }

        /// The limits requests its audit log has.
        fn asked(&self) -> usize {
            let log = std::fs::read_to_string(self.profile.audit_path()).unwrap_or_default();
            log.lines()
                .filter(|line| line.contains("limits_by"))
                .count()
        }
    }

    /// Connects worker `name` on the machine with Proofkin home `machine` to `boss`, letting it
    /// control what `grant` covers; none: nothing.
    async fn worker(
        boss: &Boss,
        machine: &Path,
        name: &str,
        grant: Option<ControlScope>,
    ) -> Worker {
        let profile = Profile::open_in(machine, name).unwrap();
        let mut config = AgentConfig::new(name, iroh::SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.machine_home = Some(machine.to_path_buf());
        config.worktrees_dir = profile.dir.join("worktrees");
        let mut owner = trusted("boss", boss.agent.id(), Vec::new());
        owner.can_control = grant.is_some();
        config.trust.allow(owner);
        let scope = grant.unwrap_or_default();
        config.trust.set_control_scope(&boss.agent.id(), scope);
        config.trust.save(&profile.trust_path()).unwrap();
        config.pause_profile = Some(profile.clone());
        let (agent, events) = Agent::bind(config).await.unwrap();
        boss.agent.allow(trusted(name, agent.id(), Vec::new()));
        boss.agent.connect(agent.addr()).await.unwrap();
        until("the worker reports its machine and grant", || {
            boss.agent.peers().iter().any(|peer| {
                peer.name == name
                    && peer.machine.is_some()
                    && peer.can_control == grant.is_some()
                    && peer.control_scope == scope
            })
        })
        .await;
        Worker {
            agent,
            profile,
            _events: events,
        }
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(60), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}"));
    }

    /// Shows a budget of 2 proposed to `agents`, as the boss's review does, and returns its id.
    fn show_budget(boss: &Boss, agents: &[&str]) -> String {
        let peers = boss.agent.peers();
        let proposals: Vec<_> = agents.iter().map(|a| propose(a, budget(2))).collect();
        let now = now_ms();
        let cards = cards(&proposals, &peers, now);
        let id = cards[0].id.clone();
        for (proposal, card) in proposals.iter().zip(cards) {
            assert_eq!(card.id, id, "one proposal for the machine");
            let reviews = &boss.server.shared.capacity;
            reviews.show(proposal, &offered(), card, now);
        }
        id
    }

    fn apply_path(id: &str) -> String {
        format!("/api/capacity/proposals/{id}/apply")
    }

    /// The proposal on `agent`'s card, as the page gets it.
    fn on_card(boss: &Boss, agent: &str) -> Value {
        let peers = boss.agent.peers();
        boss.server.shared.capacity.shown(agent, &peers)
    }

    /// #4450: one request sets the proposed budget on both agents of the machine, in their own
    /// profiles and audit logs, and on no agent of another machine. The page's state says it
    /// was applied, also once the budget is in effect and the minute's review looked, and
    /// applying it again asks no agent again. The other limits a boss set there stay.
    #[tokio::test]
    async fn applying_a_proposal_sets_its_budget_on_each_agent_of_its_machine_only() {
        let (machine, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let boss = boss().await;
        let all = Some(ControlScope::default());
        let w1 = worker(&boss, machine.path(), "w1", all).await;
        let w2 = worker(&boss, machine.path(), "w2", all).await;
        let far = worker(&boss, other.path(), "far", all).await;
        let slots = ResourceLimits {
            tasks: Some(1),
            ..ResourceLimits::default()
        };
        boss.agent
            .request_peer_limits("w1", slots, false)
            .await
            .unwrap();
        let id = show_budget(&boss, &["w1", "w2"]);
        let before = on_card(&boss, "w1");
        assert_eq!(before["limits"], json!({ "machine_tasks": 2 }));
        assert_eq!(before["applied_at_ms"], Value::Null);
        let each = |status: &str| {
            BTreeMap::from(["w1", "w2"].map(|agent| (agent.to_owned(), status.to_owned())))
        };
        assert_eq!(standings(&before["targets"]), each("ready"));

        let (status, answer) = boss.post(&apply_path(&id), Value::Null).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["id"], id);
        assert!(answer["applied_at_ms"].is_u64(), "{answer}");
        assert_eq!(standings(&answer["targets"]), each("applied"));
        assert_eq!(
            [w1.budget(), w2.budget(), far.budget()],
            [Some(2), Some(2), None]
        );
        assert_eq!([w1.asked(), w2.asked(), far.asked()], [2, 1, 0]);
        let kept = w1.profile.reload().unwrap().config.effective_limits();
        assert_eq!(kept.tasks, Some(1));

        until("the boss sees the budget in effect", || {
            let peers = boss.agent.peers();
            let on = |name: &str| peers.iter().find(|peer| peer.name == name);
            ["w1", "w2"].iter().all(|name| {
                on(name).is_some_and(|peer| crate::capacity::in_effect(&budget(2), true, peer))
            })
        })
        .await;
        review(&boss.server.shared).await;
        let mut page = Value::Null;
        for _ in 0..600 {
            let state = boss.get("/api/state?refresh=1").await.1;
            let peers = state["peers"].as_array().unwrap().iter();
            page = peers
                .filter(|peer| peer["name"] == "w2")
                .map(|peer| peer["capacity_proposal"].clone())
                .next()
                .unwrap_or_default();
            if page["applied_at_ms"].is_u64() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(page["applied_at_ms"], answer["applied_at_ms"]);
        assert_eq!(page["targets"], answer["targets"]);

        let (status, again) = boss.post(&apply_path(&id), Value::Null).await;
        assert_eq!((status, &again), (200, &answer));
        assert_eq!([w1.asked(), w2.asked()], [2, 1]);
        for worker in [w1, w2, far] {
            worker.agent.shutdown().await;
        }
        boss.agent.shutdown().await;
    }

    /// #4450: an agent whose owner's range refuses the budget is named with its own words and
    /// the command that sets it there, and one that went away as offline, while the other agent
    /// gets it. Applying it again asks the one that refused again, not the one that took it.
    #[tokio::test]
    async fn applying_a_proposal_names_the_agents_that_fail_and_sets_the_others() {
        let machine = tempfile::tempdir().unwrap();
        let boss = boss().await;
        let all = Some(ControlScope::default());
        let w1 = worker(&boss, machine.path(), "w1", all).await;
        let strict = worker(&boss, machine.path(), "strict", all).await;
        let gone = worker(&boss, machine.path(), "gone", all).await;
        let range = |most| crate::protocol::LimitRanges {
            machine_tasks_max: Some(most),
            ..Default::default()
        };
        strict
            .profile
            .update_limit_ranges(&range(1), false)
            .unwrap();
        let id = show_budget(&boss, &["w1", "strict", "gone"]);
        gone.agent.shutdown().await;
        until("the boss sees it gone", || {
            !boss.agent.peers().iter().any(|peer| peer.name == "gone")
        })
        .await;

        let (status, answer) = boss.post(&apply_path(&id), Value::Null).await;
        assert_eq!(status, 200, "{answer}");
        let command = "proofkin agent limits --machine-tasks 2 --profile <its profile>";
        let refused = &answer["targets"][1];
        assert_eq!(
            answer["targets"][0],
            json!({ "agent": "w1", "status": "applied" })
        );
        assert_eq!(refused["status"], "refused");
        let why = refused["why"].as_str().unwrap();
        assert!(
            why.contains("machine tasks: 2 is over this agent's maximum of 1"),
            "{why}"
        );
        assert_eq!(refused["command"], command);
        assert_eq!(
            answer["targets"][2],
            json!({ "agent": "gone", "status": "offline", "why": "gone is not connected" })
        );
        assert_eq!(
            [w1.budget(), strict.budget(), gone.budget()],
            [Some(2), None, None]
        );
        assert_eq!(on_card(&boss, "strict")["targets"], answer["targets"]);

        strict
            .profile
            .update_limit_ranges(&range(4), false)
            .unwrap();
        let (_, again) = boss.post(&apply_path(&id), Value::Null).await;
        assert_eq!(again["targets"][1]["status"], "applied", "{again}");
        assert_eq!([w1.asked(), strict.asked()], [1, 1]);
        assert_eq!(strict.budget(), Some(2));
        for worker in [w1, strict] {
            worker.agent.shutdown().await;
        }
        boss.agent.shutdown().await;
    }

    /// Connects a stand-in `name` to `boss` that lets it set its limits and speaks the protocol
    /// itself: it takes the first request for them, sends them to the receiver returned, and is
    /// gone without an answer.
    async fn drops_once_asked(
        boss: &Boss,
        name: &str,
    ) -> tokio::sync::oneshot::Receiver<ResourceLimits> {
        use crate::protocol::{ALPN, Message, write_message};
        use tokio::io::AsyncBufReadExt;

        let key = iroh::SecretKey::generate();
        boss.agent.allow(trusted(name, key.public(), Vec::new()));
        let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .secret_key(key)
            .alpns(vec![ALPN.to_vec()])
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        let addr = endpoint.addr();
        let says = [
            json!({
                "type": "hello", "name": name, "version": env!("CARGO_PKG_VERSION"),
                "addr": addr, "capabilities": [],
            }),
            json!({
                "type": "load", "running": 0, "queued": 0, "slots": 2,
                "machine": {
                    "id": "6f1c0f5e-3c1a-4c55-9d8e-2f0a7d3b9e11",
                    "tasks_running": 0, "checks_running": 0, "checks_waiting": 0,
                },
            }),
        ]
        .map(|message| serde_json::from_value::<Message>(message).unwrap());
        let (took, taken) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let conn = endpoint.accept().await.unwrap().await.unwrap();
            let (mut writer, reader) = conn.accept_bi().await.unwrap();
            let mut lines = tokio::io::BufReader::new(reader).lines();
            lines.next_line().await.unwrap().expect("the boss's hello");
            for message in &says {
                write_message(&mut writer, message).await.unwrap();
            }
            let allows = Message::ControlPermission {
                allowed: true,
                scope: Some(ControlScope::default()),
            };
            write_message(&mut writer, &allows).await.unwrap();
            while let Some(line) = lines.next_line().await.unwrap() {
                if let Ok(Message::LimitsRequest { limits, .. }) = serde_json::from_str(&line) {
                    endpoint.close().await;
                    took.send(limits).unwrap();
                    return;
                }
            }
        });
        boss.agent.connect(addr).await.unwrap();
        until("the stand-in reports its machine and grant", || {
            boss.agent.peers().iter().any(|peer| {
                peer.name == name && peer.machine.is_some() && crate::capacity::may_set_limits(peer)
            })
        })
        .await;
        taken
    }

    /// #4450: an agent that took the request and dropped its connection before it answered may
    /// have the limits, so it is named as one that didn't answer, not as offline, which says it
    /// wasn't asked. The card keeps that while it is away and until it names its machine.
    #[tokio::test]
    async fn an_agent_that_disconnects_once_asked_is_named_as_not_answering() {
        let boss = boss().await;
        let taken = drops_once_asked(&boss, "gone").await;
        let id = show_budget(&boss, &["gone"]);

        let (status, answer) = boss.post(&apply_path(&id), Value::Null).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(taken.await.unwrap(), budget(2), "it was asked");
        assert!(boss.agent.peers().is_empty(), "it is gone");
        let target = &answer["targets"][0];
        assert_eq!(target["status"], "no_answer", "{answer}");
        assert!(target["why"].as_str().unwrap().contains("did not answer"));
        assert!(target["command"].is_string(), "{answer}");
        assert_eq!(answer["applied_at_ms"], Value::Null);
        assert_eq!(on_card(&boss, "gone")["targets"], answer["targets"]);
        let (_, again) = boss.post(&apply_path(&id), Value::Null).await;
        assert_eq!(again["targets"], answer["targets"]);

        let reviews = &boss.server.shared.capacity;
        let mut back = [peer("gone", 2, 0, 0)];
        let elsewhere = reviews.shown("gone", &back);
        assert_eq!(elsewhere["targets"][0]["status"], "elsewhere");
        back[0].machine = None;
        assert_eq!(reviews.shown("gone", &back)["targets"], answer["targets"]);
        boss.agent.shutdown().await;
    }

    /// #4450: an agent the owner didn't confirm, such as one that was offline when the dialog
    /// opened and is back since, isn't asked, and may be asked later; the one confirmed is set.
    #[tokio::test]
    async fn applying_a_proposal_asks_only_the_agents_the_owner_confirmed() {
        let machine = tempfile::tempdir().unwrap();
        let boss = boss().await;
        let all = Some(ControlScope::default());
        let w1 = worker(&boss, machine.path(), "w1", all).await;
        let back = worker(&boss, machine.path(), "back", all).await;
        let id = show_budget(&boss, &["w1", "back"]);

        let unclear = json!({ "agents": "w1" });
        let (status, _) = boss.post(&apply_path(&id), unclear).await;
        assert_eq!((status, w1.asked()), (400, 0));
        let confirmed = json!({ "agents": ["w1"] });
        let (status, answer) = boss.post(&apply_path(&id), confirmed).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(
            answer["targets"],
            json!([
                { "agent": "w1", "status": "applied" },
                { "agent": "back", "status": "ready" },
            ])
        );
        assert_eq!([w1.budget(), back.budget()], [Some(2), None]);
        assert_eq!([w1.asked(), back.asked()], [1, 0]);

        let (_, rest) = boss.post(&apply_path(&id), Value::Null).await;
        assert_eq!(rest["targets"][1]["status"], "applied", "{rest}");
        assert_eq!([w1.asked(), back.asked()], [1, 1]);
        for worker in [w1, back] {
            worker.agent.shutdown().await;
        }
        boss.agent.shutdown().await;
    }

    /// #4450: the minute's review waits for a proposal being applied, which it would take off
    /// the card by then, so the card says how applying it ended.
    #[tokio::test]
    async fn a_review_keeps_the_proposal_being_applied() {
        let boss = boss().await;
        let shared = &boss.server.shared;
        let reviews = &shared.capacity;
        let old = now_ms() - SHOWN_MS;
        let proposal = propose("w1", budget(2));
        reviews.show(&proposal, &offered(), card("7-0", &["w1"]), old);
        let applied = reviews.state.lock().unwrap().shown["w1"].clone();

        let applying = reviews.applying.lock().await;
        let mut reviewing = std::pin::pin!(review(shared));
        let waited = tokio::time::timeout(Duration::from_millis(200), &mut reviewing).await;
        assert!(waited.is_err(), "it waits");
        let took = applied.stands("w1", Standing::Applied, None);
        let at = reviews.note_applied(&applied, &[took], now_ms());
        drop(applying);
        reviewing.await;
        let shown = reviews.shown("w1", &[]);
        assert_eq!(shown["applied_at_ms"], json!(at.unwrap()));
        assert_eq!(shown["targets"][0]["status"], "applied");
        boss.agent.shutdown().await;
    }

    /// #4450: an agent that grants the boss no control, or only of its availability, is sent
    /// nothing. The card gives the command that sets the budget there before Apply… is used, and
    /// the answer does too.
    #[tokio::test]
    async fn an_agent_the_boss_may_not_control_is_sent_nothing_and_has_its_command_given() {
        let machine = tempfile::tempdir().unwrap();
        let boss = boss().await;
        let availability = ControlScope {
            availability: true,
            limits: false,
        };
        let w1 = worker(&boss, machine.path(), "w1", Some(ControlScope::default())).await;
        let closed = worker(&boss, machine.path(), "closed", None).await;
        let partly = worker(&boss, machine.path(), "partly", Some(availability)).await;
        let id = show_budget(&boss, &["w1", "closed", "partly"]);
        let refusal = |agent: &str| {
            json!({
                "agent": agent,
                "status": "not_allowed",
                "why": format!("{agent} doesn't let this agent change its limits"),
                "command": "proofkin agent limits --machine-tasks 2 --profile <its profile>",
            })
        };
        let before = on_card(&boss, "w1")["targets"].clone();
        assert_eq!(before[0], json!({ "agent": "w1", "status": "ready" }));
        assert_eq!(
            [&before[1], &before[2]],
            [&refusal("closed"), &refusal("partly")]
        );

        // A request sent to one would come back refused in its own words, and be in its feed.
        let mut events = [closed._events, partly._events];
        let (status, answer) = boss.post(&apply_path(&id), Value::Null).await;
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["targets"][0]["status"], "applied");
        assert_eq!(
            [&answer["targets"][1], &answer["targets"][2]],
            [&refusal("closed"), &refusal("partly")]
        );
        for events in &mut events {
            while let Ok(event) = events.try_recv() {
                if let crate::agent::Event::PeerControl { text, .. } = event {
                    assert!(!text.contains("limits"), "{text}");
                }
            }
        }
        assert_eq!(w1.budget(), Some(2));
        for profile in [&closed.profile, &partly.profile] {
            assert!(profile.reload().unwrap().config.boss_limits.is_none());
        }
        for agent in [w1.agent, closed.agent, partly.agent] {
            agent.shutdown().await;
        }
        boss.agent.shutdown().await;
    }

    /// #4450: a proposal that was dismissed, that no card shows, whose budget is in effect, whose
    /// machine was calm for an hour, that is a day old or that a newer one replaced isn't
    /// applied, even before the minute's review takes it off the card.
    #[test]
    fn an_outdated_or_dismissed_proposal_is_refused() {
        let peers = [peer("w1", 2, 1, 0), peer("w2", 2, 1, 0)];
        let reviews = Reviews::default();
        let show = |id: &str, agents: &[&str], tasks: u32, at: u64| {
            for agent in agents {
                let proposal = propose(agent, budget(tasks));
                reviews.show(&proposal, &offered(), card(id, agents), at);
            }
        };
        let samples = |memory: u64, at: u64| {
            let mut sample = sample(0, memory, 1, 0);
            sample.at_ms = at - 60_000;
            BTreeMap::from([(MACHINE.to_owned(), vec![sample])])
        };
        let refused = |peers: &[PeerInfo], memory: u64, at: u64| {
            let (status, Json(body)) = reviews
                .to_apply("7-0", peers, &samples(memory, at), at)
                .err()
                .unwrap();
            (status.as_u16(), body["error"].as_str().unwrap().to_owned())
        };
        let outdated = |why: &str| {
            let error =
                format!("That proposal is out of date: {why}. No agent's limits were changed.");
            (409, error)
        };
        let gone = (404, "That proposal is no longer shown.".to_owned());
        assert_eq!(refused(&peers, 1, NOW), gone);

        show("7-0", &["w1", "w2"], 2, NOW);
        let hour = NOW + HOUR_MS;
        let applies = reviews.to_apply("7-0", &peers, &samples(1, hour), hour);
        assert!(applies.is_ok(), "its machine is short of memory still");
        assert_eq!(
            refused(&peers, 8, hour),
            outdated("its machine stayed under its floors and ceiling for the last hour")
        );
        let day = NOW + SHOWN_MS;
        assert_eq!(
            refused(&peers, 1, day),
            outdated("it was made a day ago or more")
        );
        let mut lowered = peers.clone();
        lowered[0].machine.as_mut().unwrap().task_budget = Some(2);
        assert!(
            reviews
                .to_apply("7-0", &lowered, &samples(1, NOW), NOW)
                .is_ok(),
            "w2 doesn't have it yet"
        );
        lowered[1].machine.as_mut().unwrap().task_budget = Some(1);
        assert_eq!(
            refused(&lowered, 1, NOW),
            outdated("its change is in effect already")
        );

        show("8-0", &["w2"], 1, hour);
        assert_eq!(
            refused(&peers, 1, hour),
            outdated("a newer one for its machine replaced it")
        );
        assert_eq!(reviews.dismiss("8-0", hour).unwrap(), 1);
        assert_eq!(reviews.dismiss("7-0", hour).unwrap(), 1);
        assert_eq!(refused(&peers, 1, hour), gone);
    }

    /// #4450: a budget of 6 proposed to office and reader, then one of 2 to office, which its
    /// owner applies there: the newer one leaves the card, but the older one, still on reader's,
    /// isn't applied once reader is back, as it would raise office's budget again.
    #[test]
    fn a_replaced_proposal_is_refused_once_the_newer_one_is_in_effect() {
        let mut peers = [peer("office", 2, 1, 0), peer("reader", 2, 1, 0)];
        let reviews = Reviews::default();
        let show = |agents: &[&str], tasks: u32, at: u64| {
            let proposals: Vec<_> = agents.iter().map(|a| propose(a, budget(tasks))).collect();
            let cards = cards(&proposals, &peers, at);
            let id = cards[0].id.clone();
            for (proposal, card) in proposals.iter().zip(cards) {
                reviews.show(proposal, &offered(), card, at);
            }
            id
        };
        let older = show(&["office", "reader"], 6, NOW);
        show(&["office"], 2, NOW + 1);
        peers[0].machine.as_mut().unwrap().task_budget = Some(2);
        let history = BTreeMap::new();
        assert!(reviews.retire(&peers[..1], &history, NOW + 2));
        assert!(reviews.shown("office", &peers).is_null());
        assert_eq!(reviews.shown("reader", &peers)["id"], older);

        let applied = reviews.to_apply(&older, &peers, &history, NOW + 3);
        let (status, Json(body)) = applied.err().expect("it is refused");
        assert_eq!(status, StatusCode::CONFLICT);
        let error = body["error"].as_str().unwrap();
        assert!(error.contains("a newer one for its machine replaced it"));
    }

    /// #4450: a proposal shows as applied for a day from when an agent took it, though it is in
    /// effect and its machine calm, and takes the older one it replaced off that agent's card. An
    /// agent that moved to another machine since isn't asked; one that took it before it moved
    /// still did, on the machine the proposal names.
    #[test]
    fn an_applied_proposal_stays_on_the_card_for_a_day() {
        let mut peers = [peer("w1", 2, 1, 0), peer("w2", 2, 1, 0)];
        let reviews = Reviews::default();
        reviews.show(
            &propose("w1", budget(3)),
            &offered(),
            card("6-0", &["w1"]),
            NOW,
        );
        let later = NOW + 1;
        let both = card("7-0", &["w1", "w2"]);
        reviews.show(&propose("w2", budget(2)), &offered(), both, later);
        peers[1].machine.as_mut().unwrap().id = "elsewhere".into();
        let shown = reviews
            .to_apply("7-0", &peers, &BTreeMap::new(), later)
            .ok()
            .unwrap();
        let moved = shown.target("w2", &peers);
        assert_eq!(moved.status, Standing::Elsewhere);
        assert_eq!(moved.why.as_deref(), Some("w2 runs on another machine now"));
        let took = shown.stands("w1", Standing::Applied, None);
        let applied = reviews.note_applied(&shown, &[took, moved], later);
        assert_eq!(applied, Some(later));
        assert!(reviews.shown("w1", &peers).is_null(), "the older one went");

        for peer in &mut peers {
            let machine = peer.machine.as_mut().unwrap();
            machine.id = MACHINE.into();
            machine.task_budget = Some(2);
        }
        let last = later + SHOWN_MS - 1;
        assert!(!reviews.retire(&peers, &BTreeMap::new(), last));
        let card = reviews.shown("w2", &peers);
        assert_eq!(card["applied_at_ms"], later);
        assert_eq!(card["targets"][0]["status"], "applied");
        assert_eq!(card["targets"][1]["status"], "in_effect");
        peers[0].machine.as_mut().unwrap().id = "elsewhere".into();
        let card = reviews.shown("w2", &peers);
        assert_eq!(card["targets"][0]["status"], "applied");
        assert_eq!(card["machine_id"], MACHINE);
        assert!(reviews.retire(&peers, &BTreeMap::new(), last + 1));
    }

    /// #4450: once an agent took a proposal, the one left is asked again only while the
    /// proposal still applies: not after its machine's calm hour, nor a day after it was made.
    /// The card stays, says so, and keeps how each agent answered.
    #[test]
    fn a_partly_applied_proposal_is_not_applied_to_the_rest_once_out_of_date() {
        let peers = [peer("w1", 2, 1, 0), peer("w2", 2, 1, 0)];
        let reviews = Reviews::default();
        for name in ["w1", "w2"] {
            let both = card("7-0", &["w1", "w2"]);
            reviews.show(&propose(name, budget(2)), &offered(), both, NOW);
        }
        let samples = |memory: u64, at: u64| {
            let mut sample = sample(0, memory, 1, 0);
            sample.at_ms = at - 60_000;
            BTreeMap::from([(MACHINE.to_owned(), vec![sample])])
        };
        let apply = |memory: u64, at: u64| {
            let applied = reviews.to_apply("7-0", &peers, &samples(memory, at), at);
            applied.map_err(|(status, Json(body))| (status.as_u16(), body["error"].to_string()))
        };
        let shown = apply(1, NOW).ok().unwrap();
        let took = shown.stands("w1", Standing::Applied, None);
        let refused = shown.stands("w2", Standing::Refused, Some("over its maximum".into()));
        let at = NOW + HOUR_MS / 2;
        reviews.note_applied(&shown, &[took.clone(), refused], at);

        let hour = NOW + HOUR_MS;
        assert!(
            apply(1, hour).is_ok(),
            "its machine is short of memory still"
        );
        assert!(!reviews.retire(&peers, &samples(1, hour), hour));
        assert_eq!(reviews.shown("w1", &peers)["out_of_date"], Value::Null);

        let calm = "its machine stayed under its floors and ceiling for the last hour";
        let (status, error) = apply(8, hour).err().unwrap();
        assert!(status == 409 && error.contains(calm), "{status} {error}");
        assert!(reviews.retire(&peers, &samples(8, hour), hour));
        for name in ["w1", "w2"] {
            let card = reviews.shown(name, &peers);
            assert_eq!(card["out_of_date"], calm);
            assert_eq!(card["targets"][0]["status"], "applied");
            assert_eq!(card["targets"][1]["status"], "refused");
        }

        let day = NOW + SHOWN_MS;
        let (status, error) = apply(1, day).err().unwrap();
        let old = "it was made a day ago or more";
        assert!(status == 409 && error.contains(old), "{status} {error}");

        // With none left to ask, applying it again still answers how it ended.
        let both = [took, shown.stands("w2", Standing::Applied, None)];
        reviews.note_applied(&shown, &both, at);
        assert!(apply(8, day).is_ok());
    }
}
