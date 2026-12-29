//! What becomes of the steps a run waited for at peers when this agent restarted (#1991).
//!
//! As it starts, this agent names to each peer the steps its kept runs still wait for there
//! (see [`crate::agent::AgentConfig::kept_steps`]), so the peer keeps them until each run sends
//! its step again, however slow the restart. A step its peer stopped all the same, because the
//! peer is older or its wait ran out, comes back "no longer waits for it": soon after the
//! restart that is a machine reason, not the step's own failure, and its run sends it again as
//! new work. Each one's card and the feed say what became of it. A step that goes on at its peer
//! goes on with the timeout clock its run kept (#4360).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use super::step_clock::{KeptClock, StepClock};
use super::{RunContext, SentStep, SentWork};
use crate::agent::{Agent, Delivered};

/// How long after this agent starts a step its restarted run sent again, which its peer
/// stopped as one this agent no longer waited for, is sent again as new work (#1991): the
/// slowest restarts take minutes before their runs go on, and a peer that stops such a step
/// says so within its grace of the connection.
pub const RESTART_RESEND_WINDOW: Duration = Duration::from_secs(20 * 60);

/// What became of a step its run waited for at a peer when this agent restarted (#1991): its
/// card shows it, and the feed says it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRestart {
    /// Whether its run sent it again, to its peer or as new work.
    pub sent_again: bool,
    /// The peer that had it.
    pub peer: String,
    /// What became of it, in the words its card and the feed use.
    pub text: String,
}

impl StepRestart {
    /// Its run took it up again at `peer`, which was still running it or kept its result.
    pub fn rejoined(peer: &str) -> Self {
        Self {
            sent_again: true,
            peer: peer.to_owned(),
            text: format!("sent again to {peer} after the restart"),
        }
    }

    /// `peer` had stopped it before its run sent it again, and it goes again as new work.
    pub fn resent(peer: &str) -> Self {
        Self {
            sent_again: true,
            peer: peer.to_owned(),
            text: format!(
                "{peer} had stopped it before the restarted run sent it again: it is sent again \
                 as new work, for machine reasons"
            ),
        }
    }

    /// Not sent again to `peer`: `why`.
    pub fn not_sent(peer: &str, why: &str) -> Self {
        Self {
            sent_again: false,
            peer: peer.to_owned(),
            text: format!("not sent again to {peer} after the restart: {why}"),
        }
    }
}

/// Told a step's id and what became of it after this agent restarted (see [`RestartNotes`]).
pub type RestartFn = dyn Fn(&str, &StepRestart) + Send + Sync;

/// Where a run going on after a restart tells what became of each step it waited for at a
/// peer (see [`RunContext::restarts`]).
#[derive(Clone)]
pub struct RestartNotes(pub Arc<RestartFn>);

impl std::fmt::Debug for RestartNotes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RestartNotes")
    }
}

/// Told the timeout clocks of a run's steps, by step (see [`ClockJournal`]).
pub type ClocksFn = dyn Fn(&BTreeMap<String, KeptClock>) + Send + Sync;

/// Where a run tells the timeout clocks of the tasks it waits for as they go on, so that they
/// go on after this agent restarts (#4360, see [`RunContext::clocks`]).
#[derive(Clone)]
pub struct ClockJournal(pub Arc<ClocksFn>);

impl std::fmt::Debug for ClockJournal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClockJournal")
    }
}

/// The timeout clocks a run has kept for a restart of this agent (#4360).
#[derive(Debug, Default)]
pub(super) struct KeptClocks(BTreeMap<String, KeptClock>);

impl KeptClocks {
    /// Keeps the `clocks` of the run's tasks (`task_ids`) when any has news since it was last
    /// kept.
    pub(super) fn keep(
        &mut self,
        ctx: &RunContext,
        clocks: &HashMap<String, StepClock>,
        task_ids: &HashMap<String, u64>,
    ) {
        let Some(journal) = &ctx.clocks else {
            return;
        };
        let now_ms = crate::check_history::now_ms();
        let now: BTreeMap<String, KeptClock> = clocks
            .iter()
            .filter_map(|(step, clock)| {
                let kept = clock.kept(*task_ids.get(step)?, ctx.pauses.holds(step), now_ms)?;
                Some((step.clone(), kept))
            })
            .collect();
        let news = now.iter().any(|(step, clock)| {
            self.0
                .get(step)
                .is_none_or(|before| clock.news_since(before))
        });
        if news {
            (journal.0)(&now);
            self.0 = now;
        }
    }
}

/// The timeout clock of step `step`'s work `sent` before this agent restarted, taken up again
/// now. A task goes on with the clock its run kept (#4360), unless its peer came back without
/// it (see [`StepClock::again`]); one of a run saved by an earlier
/// release, which kept none, gets a new clock with timeout `limit` that starts when its peer
/// says it runs there (#1629). Other work, such as a sign-off, counts from now.
pub(super) fn clock_again(
    ctx: &RunContext,
    step: &str,
    sent: &SentStep,
    limit: Option<u64>,
) -> StepClock {
    if !matches!(sent.work, SentWork::Task { .. }) {
        return StepClock::running(limit);
    }
    match ctx.resume.clocks.get(step) {
        Some(kept) if kept.task_id == sent.task_id => {
            StepClock::again(kept, crate::check_history::now_ms())
        }
        _ => StepClock::at_member(limit),
    }
}

/// The steps in `sent` whose work runs at a peer as a task: each with that peer's name, its
/// endpoint and the task's id.
pub(crate) fn tasks_at_peers(
    sent: &BTreeMap<String, SentStep>,
) -> Vec<(String, String, EndpointId, u64)> {
    sent.iter()
        .filter(|(_, sent)| matches!(sent.work, SentWork::Task { .. }))
        .filter_map(|(step, sent)| {
            let peer = sent.peer_id.as_deref()?.parse::<EndpointId>().ok()?;
            Some((step.clone(), sent.peer.clone(), peer, sent.task_id))
        })
        .collect()
}

/// What a run going on after a restart did with the steps it waited for at peers.
#[derive(Debug, Default)]
pub(super) struct Restarts {
    /// The steps it took up again at their peers, while that work runs.
    rejoined: HashSet<String>,
    /// What each step it sent again as new work says, by step.
    notes: HashMap<String, String>,
}

impl Restarts {
    /// Step `step`'s task was taken up again at `peer`.
    pub(super) fn rejoined(&mut self, ctx: &RunContext, step: &str, peer: &str) {
        self.rejoined.insert(step.to_owned());
        tell(ctx, step, &StepRestart::rejoined(peer));
    }

    /// Step `step`'s work ended: whether it was its task taken up again after the restart.
    pub(super) fn ended(&mut self, step: &str) -> bool {
        self.rejoined.remove(step)
    }

    /// Whether step `step`, whose task taken up again after the restart (`rejoined`) ended with
    /// `result` from `peer`, is sent again as new work: its peer stopped it as one this agent
    /// no longer waited for, within [`RESTART_RESEND_WINDOW`] of this agent's start. Its card
    /// and the feed say so (see [`Self::note`]).
    pub(super) fn send_again(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        step: &str,
        peer: &str,
        rejoined: bool,
        result: &Result<Delivered>,
    ) -> bool {
        if !rejoined
            || !stopped_unreplayed(result)
            || !agent.restarted_within(RESTART_RESEND_WINDOW)
        {
            return false;
        }
        let restart = StepRestart::resent(peer);
        tell(ctx, step, &restart);
        self.notes.insert(step.to_owned(), restart.text);
        true
    }

    /// What step `step`'s card and result say, if it was sent again as new work.
    pub(super) fn note(&self, step: &str) -> Option<String> {
        self.notes.get(step).cloned()
    }

    /// Once the run ends, rather than stops with this agent (which keeps them for its next
    /// start): lets go of the steps in `left` it never took up again, which this agent named to
    /// their peers as its kept runs' (see [`Agent::release_kept_steps`]). Each one's peer is
    /// told to stop it, and its card and the feed say so.
    pub(super) fn let_go(agent: &Agent, ctx: &RunContext, left: &BTreeMap<String, SentStep>) {
        let at_peers = tasks_at_peers(left);
        if at_peers.is_empty() {
            return;
        }
        let ids: Vec<u64> = at_peers.iter().map(|(.., task_id)| *task_id).collect();
        let released = agent.release_kept_steps(&ids);
        for (step, peer, _, task_id) in &at_peers {
            if released.contains(task_id) {
                let why = format!("its run had ended first, and {peer} is told to stop it");
                tell(ctx, step, &StepRestart::not_sent(peer, &why));
            }
        }
    }
}

/// Whether `result` says its peer stopped the step because this agent didn't send it again in
/// time after reconnecting.
fn stopped_unreplayed(result: &Result<Delivered>) -> bool {
    match result {
        Ok(delivered) => !delivered.ok && crate::agent::not_replayed(&delivered.output),
        Err(error) => crate::agent::not_replayed(&format!("{error:#}")),
    }
}

fn tell(ctx: &RunContext, step: &str, restart: &StepRestart) {
    if let Some(notes) = &ctx.restarts {
        (notes.0)(step, restart);
    }
}
