//! A running step's way to a peer: picking the peer, waiting on it, taking work back to move
//! it, and its timeout and pauses.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Result, anyhow, bail};
use iroh::EndpointId;

use super::checking::{admits_step, checked_step, checks_held_back, unable};
use super::controls::{Moves, RunPauses, StepStopped};
use super::forecast::HeavyWork;
use super::placement::{
    Choice, FolderUse, FullMachine, NoFreeSlot, budget_full, choose_peer_with, folder_use,
    maker_skipped_text, no_shell, off_machine, origin_name, own_machine_why, round_folder_use,
    signed_out_wait, waits_for_member,
};
use super::pull_requests::pr_branch_sources;
use super::step_clock::{StepClock, TimedOut};
use super::{
    KeptWork, Plan, Recipients, RunContext, RunRetries, SentStep, SentWork, SquadStore, Step,
    StepRoute, StepState, Target,
};
use crate::agent::{Agent, ApprovalSteps, Delivered, PeerGone, PeerInfo, PeerPaused, SendCheck};
use crate::check_history::CheckHistory;
use crate::llm::LlmTask;
use crate::llm::policy::tools::NO_POWERSHELL;
use crate::protocol::{Phase, Progress};

#[cfg(doc)]
use super::Resume;

#[derive(Default)]
struct Loads {
    by_peer: HashMap<String, usize>,
    pending_by_machine: HashMap<String, u64>,
}

fn loads(agent: &Agent, peers: &[PeerInfo]) -> Loads {
    let mut loads = Loads::default();
    for peer in peers {
        let pending = agent.pending_to(peer.id);
        let others = peer.load.map_or(0, |load| {
            (load.running as usize)
                .saturating_add(load.queued as usize)
                .saturating_sub(load.yours as usize)
        });
        loads
            .by_peer
            .insert(peer.name.clone(), others.saturating_add(pending));
        if pending > 0
            && let Some(machine) = &peer.machine
        {
            // Count dispatches as soon as we send them, before another report can arrive.
            *loads
                .pending_by_machine
                .entry(machine.id.clone())
                .or_default() += pending as u64;
        }
    }
    loads
}

/// Why a squad step may move to another member: it never ran on its peer (refused,
/// or the peer stopped first), its provider's sign-in failed there (#4476), or the peer dropped
/// and didn't come back.
pub fn movable(result: &Result<Delivered>) -> Option<String> {
    match result {
        Ok(Delivered {
            model_refused: Some(refusal),
            ..
        }) if refusal.sign_in => Some(refusal.summary()),
        Ok(d) if d.refused => Some(
            d.output
                .lines()
                .next()
                .unwrap_or("it refused the step")
                .to_owned(),
        ),
        Err(error) if error.is::<PeerGone>() || error.is::<PeerPaused>() => {
            Some(format!("{error:#}"))
        }
        _ => None,
    }
}

/// Why step `step`'s peer `peer` is gone on purpose (#1309), when the step goes to its squad
/// at once and, if no member can take it, waits at the boss for one rather than for that
/// peer: a step a model runs (a pull request step is resumed and taken over as before) on a
/// squad, or pinned with a fallback squad. One pinned without waits at the boss too once its
/// peer was removed from the allowlist; when its peer stopped it fails as before, and the boss
/// resumes it once the peer is back.
pub(super) fn gone_peer(agent: &Agent, step: &Step, peer: &str) -> Option<String> {
    if !step.runs_model() {
        return None;
    }
    let departure = agent.departure(peer)?;
    let squad = matches!(step.target, Target::Squad(_)) || step.fallback.is_some();
    (squad || departure.removed).then_some(departure.why)
}

/// What a step whose peer is gone on purpose (`why`) says while it waits at the boss
/// (#1309): for a member of its squad, with why none can take it now (`error`), or, pinned,
/// for its peer to be allowed again or its owner to move it.
pub(super) fn gone_wait(why: &str, step: &Step, error: Option<&anyhow::Error>) -> String {
    match (&step.target, error) {
        (Target::Peer(name), _) => format!(
            "{why}: it waits here until {name} is allowed again and connects, or you move it \
             (Move to…)"
        ),
        (target, Some(error)) => {
            format!("waiting for a member of {target} to take it: {why}; {error:#}")
        }
        (target, None) => format!("waiting for a member of {target} to take it: {why}"),
    }
}

/// The wait of a step `peer` refused for its full queue: "waiting: bob's queue is full, 10 of
/// 10". It goes when the queue has room.
pub(super) fn queue_full_wait(peer: &str, output: &str) -> Option<String> {
    let (queued, limit) = crate::agent::queue_full_in(output)?;
    Some(format!(
        "waiting: {peer}'s queue is full, {queued} of {limit}"
    ))
}

pub(super) enum StepMove<'a> {
    Unstarted(String),
    Stopped { result: &'a Delivered, why: &'a str },
}

pub(super) fn step_move<'a>(
    step: &Step,
    result: &'a Result<Delivered>,
    handed_on: bool,
) -> Option<StepMove<'a>> {
    if !matches!(step.target, Target::Squad(_)) || handed_on {
        return None;
    }
    if let Ok(result) = result
        && !result.ok
        && !result.refused
        && (result.evidence.is_none() || result.verified)
        && let Some(why) = result.stopped.as_deref()
    {
        return Some(StepMove::Stopped { result, why });
    }
    movable(result).map(StepMove::Unstarted)
}

/// A step's work: its result, to come.
pub(super) type Work = std::pin::Pin<Box<dyn Future<Output = Result<Delivered>> + Send>>;

/// Whether a member's progress says the step waits for its machine: its resources (see
/// [`crate::resources::is_wait`]) or a free slot in the machine's task budget.
pub(super) fn held_by_machine(progress: &Progress) -> bool {
    progress.phase == Phase::Queued
        && (crate::resources::is_wait(&progress.text)
            || progress.text.contains(crate::check_slots::MACHINE_FULL))
}

/// Whether a squad step that waited long on the machine `held` (its ID, if known) of its
/// member, as [`held_by_machine`] says, moves to `next`, the member squad placement picks
/// besides that one: a member on another machine, which isn't under a floor nor, as the last
/// report of `next` or of another of `peers` on it says, at its task budget, where the step
/// would only wait again (#2266).
pub(super) fn moves_off_machine(held: Option<&str>, next: &PeerInfo, peers: &[PeerInfo]) -> bool {
    next.machine.as_ref().is_none_or(|machine| {
        machine.under_floor().is_none()
            && held != Some(machine.id.as_str())
            && budget_full(next, peers).is_none()
    })
}

/// Whether `peer` can start a step now (#1286): see [`start_refusal`]. Placement already left
/// out members whose folder is busy.
pub(super) fn starts_now(peer: &PeerInfo) -> bool {
    start_refusal(peer).is_none()
}

/// Why `peer` can't start a step now, if it can't (#1286): it is paused, doesn't say how busy
/// it is, has no free task slot past the tasks waiting for one, or its machine has no room for
/// a task, as its agent would hold one back: it runs as many tasks as its budget allows (see
/// [`NoFreeSlot`]), or is under one of its floors (#1670), or, withholding its readings, it says
/// so (#1214).
pub(super) fn start_refusal(peer: &PeerInfo) -> Option<String> {
    let name = &peer.name;
    if let Some(pause) = peer.pause() {
        return Some(pause.summary());
    }
    let Some(load) = peer.load else {
        return Some(format!("{name} doesn't say how busy it is"));
    };
    if load.paused {
        return Some(format!("{name} is paused"));
    }
    // It would refuse the step for its hourly limit for this agent (#2205).
    if let Some(quota) = load.quota_hold() {
        return Some(format!(
            "{name} reached its hourly limit ({} tasks)",
            quota.per_hour
        ));
    }
    match NoFreeSlot::of(peer) {
        Some(NoFreeSlot::Member {
            running,
            slots,
            queued,
        }) => {
            let queued = match queued {
                0 => String::new(),
                n => format!(", {n} queued"),
            };
            return Some(format!(
                "{name} has no free slot ({running} of {slots} in use{queued})"
            ));
        }
        Some(NoFreeSlot::Machine { running, budget }) => {
            return Some(format!(
                "{name}'s machine has no free slot ({running} of {budget} in use)"
            ));
        }
        None => {}
    }
    if let Some(machine) = &peer.machine
        && let Some(why) = machine.under_floor()
    {
        return Some(format!("{name}'s machine has {why}"));
    }
    (load.room == Some(false)).then(|| format!("{name}'s machine has no room for a task now"))
}

/// The members among `members` (the online members of pull request step `step`'s squad),
/// besides `holder` (the peer the step's round waits on), that can't start that round now,
/// with why (#1670): see [`start_blocker`]. With `full`, `holder`'s machine, whose task budget
/// has no free slot as `holder` says, none of its other members can either (#2266).
pub(super) fn round_blocked<'a>(
    step: &Step,
    members: impl IntoIterator<Item = &'a PeerInfo>,
    holder: &str,
    full: Option<&FullMachine>,
    own: impl Fn(&PeerInfo, &str) -> Vec<String>,
) -> Vec<(String, String)> {
    let members: Vec<&PeerInfo> = members.into_iter().collect();
    members
        .iter()
        .filter(|member| member.name != holder)
        .filter_map(|member| {
            let why = start_blocker(step, member, full, &members, &own)?;
            Some((member.name.clone(), why))
        })
        .collect()
}

/// Why `member` can't start `step` now, or a round of pull request step `step`, if it can't
/// (#1670, #1714): see [`start_refusal`]; it has no PowerShell 7 for its model's shell (#4895,
/// see [`no_shell`]); it is another member of `full`, the machine whose task
/// budget has no free slot as the member the work waits on says, or its machine has none as
/// another of `members` there last reported (#2266, see [`budget_full`]); or its folder for the
/// step runs as many tasks as it may, `own` naming the boss's tasks in a member's folder.
fn start_blocker(
    step: &Step,
    member: &PeerInfo,
    full: Option<&FullMachine>,
    members: &[&PeerInfo],
    own: impl Fn(&PeerInfo, &str) -> Vec<String>,
) -> Option<String> {
    start_refusal(member)
        .or_else(|| no_shell(step, member).map(|_| format!("{} {NO_POWERSHELL}", member.name)))
        .or_else(|| full?.holds(member))
        .or_else(|| {
            let (running, budget) = budget_full(member, members.iter().copied())?;
            Some(format!(
                "{}'s machine has no free slot ({running} of {budget} in use)",
                member.name
            ))
        })
        .or_else(|| {
            let folder = step.share.as_deref()?;
            let own = own(member, folder);
            let used = folder_use(step, member, &own)
                .or_else(|| round_folder_use(step, member, &own))
                .filter(FolderUse::full)?;
            Some(format!(
                "{}'s {} folder is busy: {}",
                member.name,
                used.folder,
                used.users()
            ))
        })
}

/// The members among `members` (the online members of squad step `step`'s squad), besides
/// `holder` (the member it is queued on), it doesn't move to, with why (#1714): those that can't
/// start it now, as for a pull request step's round (see [`start_blocker`], #1670), among them
/// every other member of `full`, `holder`'s machine when `holder` says the step waits for a free
/// slot in its task budget, and each member of a machine another of `members` there reports at
/// its budget (#2266); the member that did the work it checks (`maker`): its check stays
/// independent (#1671); one whose tools fail the step's checks while its holder's pass them, as
/// squad placement skips one; and one `cant_go_on` says can't take the unfinished work the step
/// goes on from (see [`cant_take_up`], #4923), unless `holder` is that maker, as its check being
/// independent comes first.
pub(super) fn shift_left_out<'a>(
    step: &Step,
    members: &[&'a PeerInfo],
    holder: &str,
    full: Option<&FullMachine>,
    maker: Option<&str>,
    own: impl Fn(&PeerInfo, &str) -> Vec<String>,
    cant_go_on: impl Fn(&PeerInfo) -> Option<String>,
) -> Vec<(&'a PeerInfo, String)> {
    let holder_passes = members
        .iter()
        .any(|member| member.name == holder && checks_held_back(step, member).is_empty());
    let share = step.share.as_deref().unwrap_or_default();
    members
        .iter()
        .copied()
        .filter(|member| member.name != holder)
        .filter_map(|member| {
            let why = start_blocker(step, member, full, members, &own)
                .or_else(|| {
                    (maker == Some(member.name.as_str()))
                        .then(|| maker_skipped_text(step, &member.name))
                })
                .or_else(|| {
                    let failing = checks_held_back(step, member);
                    (holder_passes && !failing.is_empty()).then(|| {
                        format!(
                            "{} skipped in '{share}': {}",
                            member.name,
                            failing.join("; ")
                        )
                    })
                })
                .or_else(|| {
                    (maker != Some(holder))
                        .then(|| cant_go_on(member))
                        .flatten()
                })?;
            Some((member, why))
        })
        .collect()
}

/// Why a member can't take the unfinished work squad `step` goes on from, if `holder`, where it
/// is queued, can: waiting there keeps that work, which moving to such a member would leave
/// behind (#4923). No other member can take what no patch has all of, such as work with an
/// earlier attempt's beside it: only the member that kept it goes on from it.
pub(super) fn cant_take_up(
    ctx: &RunContext,
    step: &Step,
    holder: &PeerInfo,
) -> impl Fn(&PeerInfo) -> Option<String> {
    let refusal = |work: &super::CutWork, peer: &PeerInfo| {
        if peer.name == work.peer {
            return None;
        }
        match work.patch_elsewhere(ctx.recipients.runs_dir.as_deref()) {
            Ok(_) => super::left_work::refusal(peer, step),
            Err(why) => Some(format!(
                "{} can't be given {}: {why}",
                peer.name,
                work.kept()
            )),
        }
    };
    let work = matches!(step.target, Target::Squad(_))
        .then(|| ctx.retries.of(&step.id))
        .flatten()
        .map(|retried| retried.work)
        .filter(|work| work.progressed() && !work.none_kept && refusal(work, holder).is_none());
    move |peer| refusal(work.as_ref()?, peer)
}

/// Why a squad step sent to a member of `#squad`, whose model hasn't started there, moves
/// (#1286), given where it would go next (`next`): its member left the squad (`member` is
/// false), or the step is queued there (`queued`: that member, and what the step's card says)
/// while another member can start it now. Squad placement picked `next` among those, the others
/// left out (`left_out`, see [`shift_left_out`]): off the boss's own machine (`own_machine`)
/// first, and on it only while no member elsewhere can start it now, the card then saying why
/// as when a step is placed there (#1714). None: it stays.
pub(super) fn shift_reason(
    squad: &str,
    member: bool,
    queued: Option<(&PeerInfo, &str)>,
    next: &Result<Choice>,
    own_machine: Option<&str>,
    left_out: &[(&PeerInfo, String)],
) -> Option<String> {
    match next {
        Ok(_) if !member => Some(format!("it left #{squad}")),
        Err(error) if !member && waits_for_member(error) => Some(format!("it left #{squad}")),
        Ok(choice) if starts_now(&choice.peer) => {
            let (holder, card) = queued?;
            let card = crate::runs::one_line(card);
            let to = &choice.peer.name;
            // On the boss's machine, though members elsewhere were passed over, its card names
            // each of them, as when a step is placed there: by its slots when it has no free
            // one, its own member first, else by why it was left out.
            let elsewhere = |peer: &&PeerInfo| off_machine(peer, own_machine);
            let passed: Vec<_> = left_out
                .iter()
                .filter(|(peer, _)| elsewhere(peer))
                .collect();
            if !off_machine(&choice.peer, own_machine) && (elsewhere(&holder) || !passed.is_empty())
            {
                let slots = |peer: &PeerInfo| Some(NoFreeSlot::of(peer)?.named(&peer.name));
                let mut full: Vec<String> = Some(holder)
                    .filter(elsewhere)
                    .and_then(slots)
                    .into_iter()
                    .collect();
                let mut more = Vec::new();
                for (peer, why) in passed {
                    match slots(peer) {
                        Some(named) => full.push(named),
                        None => more.push(why.clone()),
                    }
                }
                more.extend(choice.why.clone());
                return Some(format!("{card}; {}", own_machine_why(to, &full, &more)));
            }
            let on = format!("on {to}: ");
            let more = choice.why.as_deref().map_or_else(String::new, |why| {
                format!("; {}", why.strip_prefix(&on).unwrap_or(why))
            });
            Some(format!("{card}; {to} can start it now{more}"))
        }
        _ => None,
    }
}

/// Where steps that haven't started go (#1050): `@peer` or `#squad` (see [`Moves`]), and
/// for a pull request step, where it was moved to take over its pull request (#1309), else
/// the peer that made a moved step's branch.
pub(super) fn routed<'a>(
    plan: &Plan,
    step: &'a Step,
    moved: &Moves,
    states: &BTreeMap<String, StepState>,
) -> std::borrow::Cow<'a, Step> {
    let to = if step.pr {
        moved.get(&step.id).cloned().or_else(|| {
            pr_branch_sources(plan, step)
                .iter()
                .filter(|source| moved.contains_key(&source.id))
                .find_map(|source| match states.get(&source.id) {
                    Some(StepState::Done { peer, .. }) => Some(Target::Peer(peer.clone())),
                    _ => None,
                })
        })
    } else {
        moved.get(&step.id).cloned()
    };
    match to {
        Some(target) if target != step.target => std::borrow::Cow::Owned(Step {
            target,
            ..step.clone()
        }),
        _ => std::borrow::Cow::Borrowed(step),
    }
}

/// `work`, unless it is taken back to move before it ends: then the peer is treated as gone
/// (see [`movable`]), and dropping `work` cancels its task there.
pub(super) async fn unless_moved(
    work: Work,
    moved: tokio::sync::oneshot::Receiver<String>,
) -> Result<Delivered> {
    tokio::select! {
        result = work => result,
        Ok(why) = moved => Err(PeerGone(why).into()),
    }
}

/// The work of `step`, sent before this agent restarted, waited for again (see
/// [`Resume`]): who it went to, and its result to come. It is left running if this
/// agent stops again, and a task doesn't keep this agent from restarting while it waits. A
/// step that stops on its peer to move has a `stop`: a pull request step's comes with the run's
/// pauses and hands on a round in progress, as [`pausing_rounds`] says; another's waits for its
/// peer to stop it before it starts again there (#4360). Its task's peer tells `clock` when the
/// task runs
/// there (see [`StepClock::at_member`]), the run's `ledger` what it does, and its `retries`,
/// before its result, that it started over (see [`RunRetries::hearing`]). `resend` tells
/// whether it may still be sent to that peer (see [`super::own_peer::send_check`]). While
/// `held` hold the plan, a task that never started there is taken back (#5226).
#[allow(clippy::too_many_arguments)]
pub(super) fn rejoin(
    agent: &Agent,
    sent: SentStep,
    resend: Option<SendCheck>,
    progress: &tokio::sync::mpsc::UnboundedSender<(String, Progress)>,
    retro: &crate::retro::Trace,
    ledger: &crate::run_ledger::Ledger,
    retries: &RunRetries,
    step: &str,
    approval_steps: Option<ApprovalSteps>,
    review: Option<crate::signoff::Review>,
    stop: Option<(
        Option<&RunPauses>,
        tokio::sync::mpsc::UnboundedReceiver<bool>,
    )>,
    clock: &StepClock,
    held: Option<&RunPauses>,
) -> (String, Work) {
    let peer = sent
        .peer_id
        .as_deref()
        .and_then(|id| id.parse::<EndpointId>().ok());
    agent.keep_on_exit(sent.task_id);
    let work: Work = match (sent.work, peer) {
        (SentWork::Task { task, origin, .. }, Some(peer)) => {
            let delegation = agent
                .rejoin_checked_task(peer, sent.task_id, *task, origin, resend)
                .keeping_logs()
                .timing_out(clock.ran_out());
            let delegation = match held {
                Some(pauses) => delegation.withdrawn_while_held(pauses),
                None => delegation,
            };
            // It doesn't keep this agent from restarting again while it waits (#1800).
            agent.keep_through_restart(sent.task_id);
            let report = retro.clone().reporting(step.to_owned(), progress.clone());
            let report = ledger.watching(step, report);
            // Its attempts' activity logs are kept as they come, with its peer (#2783).
            let report = ledger.activity().keeping(step, &sent.peer, report);
            let report = clock.clone().reporting(report);
            let report = retries.clone().hearing(step.to_owned(), report);
            match stop {
                Some((Some(pauses), hand_over)) => {
                    pausing_rounds(delegation, pauses, step, clock, report, hand_over)
                }
                Some((None, stop)) => Box::pin(delegation.stopping(stop).finish(report)),
                None => Box::pin(delegation.finish(report)),
            }
        }
        (SentWork::Task { .. }, None) => {
            Box::pin(async { Err(anyhow!("it isn't known which peer has its task")) })
        }
        (
            SentWork::Approval {
                title,
                text,
                changes,
                ..
            },
            approver,
        ) => {
            let (agent, task_id) = (agent.clone(), sent.task_id);
            let ask = crate::agent::ApprovalAsk {
                title,
                text,
                preview: BTreeMap::new(),
                changes,
            };
            Box::pin(async move {
                agent
                    .ask_approval(
                        approver,
                        task_id,
                        &ask,
                        true,
                        approval_steps,
                        review,
                        resend,
                    )
                    .await
            })
        }
        (SentWork::Changes, _) => Box::pin(async {
            Err(anyhow!(
                "this agent stopped while the step made Microsoft 365 changes: none is made again; check in Microsoft 365 which were made"
            ))
        }),
        (SentWork::PullWatch, _) => Box::pin(async {
            Err(anyhow!(
                "the run didn't keep the pull request the boss was watching"
            ))
        }),
    };
    (sent.peer, work)
}

/// `work`, cancelled (by dropping it) once `secs` of awake time have passed (time the
/// machine sleeps doesn't count, see [`crate::awake`]).
pub(super) async fn within<T>(
    secs: Option<u64>,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    match secs {
        None => work.await,
        Some(secs) => crate::awake::timeout(std::time::Duration::from_secs(secs), work)
            .await
            .unwrap_or_else(|| {
                Err(TimedOut {
                    timeout: secs,
                    ran: None,
                    waited: None,
                }
                .into())
            }),
    }
}

/// [`within`] for step `id` of a run with `pauses`, its timeout on `clock`: only the time its
/// task runs counts toward it (#1629), not the time it waits at its member before it starts,
/// the time the plan or the step is paused, nor the time its pull request is ready while
/// `pauses` hold its merge (#2607, see [`StepClock`]); a step it cancels says how long it ran
/// and had waited ([`TimedOut`]). When `stoppable`, pausing the step stops its work
/// ([`StepStopped`]; dropping the work cancels its task) to start it again once resumed. Pausing
/// the plan, or having it wait, doesn't: its peer takes the step back only if it never started
/// there (#5226, see [`crate::agent::Delegation::withdrawn_while_held`]). A step that waits for
/// its peer to stop it, to start again there, goes on until its peer answers: neither its
/// timeout nor a pause ends that wait (#4360).
pub(super) async fn within_pauses<T>(
    clock: StepClock,
    pauses: RunPauses,
    id: String,
    stoppable: bool,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    let stopped = async {
        let mut changes = pauses.subscribe();
        if !stoppable
            || changes
                .wait_for(|p| p.steps.contains_key(&id))
                .await
                .is_err()
            || !clock.may_be_cut_short()
        {
            std::future::pending::<()>().await;
        }
    };
    let timed = async {
        match clock.limit() {
            None => work.await,
            Some(secs) => {
                let paused = || {
                    // Each look, before the tick is tallied, sees the step's hold as it is.
                    clock.hold(pauses.merge_hold(&id).is_some());
                    pauses.holds(&id) || !clock.runs()
                };
                tokio::select! {
                    result = work => result,
                    () = clock.run_out(secs, paused) => Err(clock.timed_out(secs).into()),
                }
            }
        }
    };
    tokio::select! {
        result = timed => result,
        () = stopped => Err(StepStopped.into()),
    }
}

/// A pull request step's delegated work, whose peer makes no round and doesn't merge while
/// the plan or the step is paused (see [`crate::agent::Delegation::pause_with`]), and is told
/// to stop it, handing on a round in progress, once `hand_over` fires (see
/// [`crate::agent::Delegation::stopping`]). Its peer hears what is left of its timeout on
/// `clock`, so that a round there ends before it with its edits kept (#4664).
pub(super) fn pausing_rounds(
    delegation: crate::agent::Delegation,
    pauses: &RunPauses,
    step: &str,
    clock: &StepClock,
    progress: impl FnMut(Progress) + Send + 'static,
    hand_over: tokio::sync::mpsc::UnboundedReceiver<bool>,
) -> Work {
    let (held, forward) = pauses.hold_flag(step);
    delegation.record_review_decisions(pauses);
    let clock = clock.clone();
    let delegation = delegation
        .pause_with(held)
        .ending_within(move || clock.time_left())
        .stopping(hand_over);
    Box::pin(async move {
        tokio::select! {
            result = delegation.finish(progress) => result,
            () = forward => Err(anyhow!("the plan's pauses ended")),
        }
    })
}

/// The owner's allowlist as it is at this moment, for a check at send time.
pub(super) fn fresh_recipients(agent: &Agent, ctx: &RunContext) -> Recipients {
    Recipients {
        trust: agent.trusted(),
        ..ctx.recipients.clone()
    }
}

/// [`fresh_recipients`], with who is the owner's own as their profile tells at this moment too
/// (see [`super::own_peer::as_now`]): for what goes only to the owner's own peers.
pub(super) fn own_recipients(agent: &Agent, ctx: &RunContext) -> Recipients {
    super::own_peer::as_now(agent.trusted(), &ctx.recipients, ctx.owner_profile.as_ref())
}

/// A stopped squad step needs another member, not merely a connected squad.
pub(crate) fn check_resume_members(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    avoid: &BTreeMap<String, String>,
) -> Result<()> {
    for step in &plan.steps {
        if let (Target::Squad(squad), Some(stopped)) = (&step.target, avoid.get(&step.id)) {
            let able = squads.online(squad, peers).is_some_and(|members| {
                members.into_iter().any(|peer| {
                    &peer.name != stopped && admits_step(peer, step) && unable(step, peer).is_none()
                })
            });
            if !able {
                bail!(
                    "step {}: no other online member of #{squad} can run it",
                    step.id
                );
            }
        }
    }
    Ok(())
}

/// Picks from connected peers, except those that handed this work down or already tried it,
/// though a step pinned to a peer goes there however often it was tried there, whoever pinned
/// it: its owner, a lead session or its plan (#2400). A pinned step whose connected peer
/// placement leaves out for another reason (see [`left_out`]) fails saying why, not that the
/// peer isn't connected. A squad step isn't started on a member about to be away, if another
/// can take it (#1943). A pull request step follows `branch`, where a member counts its rounds
/// once (#2205). Work in a work repository's folder, or carrying Microsoft 365 content or the
/// results of a step in such a folder (`carries`), goes only to a company-managed machine
/// (#2311, see [`super::managed`]). A fan-in on the plan's code model now, having run out of
/// time on its light one, goes to another machine than that try's if it can (#3830), and a squad
/// step with unfinished work to go on from to a member that can take that if one can (#4837),
/// other than the one that did the work it checks (`maker`) while another is free to (#4923).
/// With `wakes`, for work placed to be sent, not only checked:
/// while every member that could take a squad step is full, the Dev Box of another member that
/// could is woken, the step's card saying so, whether its work is queued on a member or waits
/// here for one (#886, see [`super::devbox_waits`]).
#[allow(clippy::too_many_arguments)]
pub(super) fn pick_peer(
    agent: &Agent,
    step: &Step,
    squads: &SquadStore,
    ctx: &RunContext,
    route: Option<&StepRoute>,
    maker: Option<&str>,
    history: &CheckHistory,
    heavy: &[HeavyWork],
    holder: Option<&str>,
    branch: Option<&str>,
    gate_folders: bool,
    wakes: bool,
    carries: &super::managed::Carries,
    route_refusal: impl Fn(&PeerInfo) -> Option<String>,
) -> Result<Choice> {
    // Not to a peer gone on purpose that is still closing its connection (#1309).
    let all: Vec<PeerInfo> = agent
        .peers()
        .into_iter()
        .filter(|peer| agent.departure(&peer.name).is_none())
        .collect();
    if let Target::Peer(name) = &step.target
        && !all.iter().any(|peer| &peer.name == name)
        && let Some(pause) = agent.local_peer_pause(name)
    {
        return Err(pause.into());
    }
    if let Target::Peer(name) = &step.target
        && let Some(peer) = all.iter().find(|p| &p.name == name)
        && ctx.chain.contains(&peer.id)
    {
        bail!("{name} handed this work down, so it isn't given back to it");
    }
    // Pending tasks on a machine count even if their peer can't take this step.
    let loads = loads(agent, &all);
    let kept = route.and_then(|route| route.kept.as_ref());
    let recipients = kept
        .filter(|work| !work.labels.is_empty())
        .map(|_| fresh_recipients(agent, ctx));
    // By the allowlist and the owner's profile as they are now, a step for the owner's own
    // peer goes to no one else's (`pin=own`, #3053), nor does one that comes after it.
    let own = (step.pin.own || carries.own).then(|| own_recipients(agent, ctx));
    let leaves_out = |p: &PeerInfo| {
        own.as_ref()
            .and_then(|recipients| super::own_peer::refusal(step, p, recipients, squads))
            .or_else(|| left_out(step, p, ctx, kept, recipients.as_ref()))
    };
    if let Target::Peer(name) = &step.target
        && let Some(peer) = all.iter().find(|p| &p.name == name)
        && let Some(why) = leaves_out(peer)
    {
        bail!("{why}");
    }
    // Its provider's sign-in failed there when this very step ran there (#4476): it isn't sent
    // back until that ends.
    if let Target::Peer(name) = &step.target
        && route.is_some_and(|route| route.signed_out.contains(name))
        && let Some(peer) = all.iter().find(|p| &p.name == name)
        && let Some(wait) = signed_out_wait(step, peer)
    {
        return Err(wait.into());
    }
    let peers: Vec<PeerInfo> = all
        .into_iter()
        .filter(|p| !ctx.chain.contains(&p.id))
        .filter(|p| {
            matches!(&step.target, Target::Peer(name) if *name == p.name)
                || !route.is_some_and(|route| route.tried.contains(&p.name))
        })
        .filter(|p| leaves_out(p).is_none())
        .collect();
    // A pull request step's rounds count once toward a member's hourly quota (#2205): a round
    // of one counted there already, on its branch, isn't held back by it.
    let peers: Vec<PeerInfo> = match branch.filter(|_| step.pr) {
        Some(branch) => peers
            .into_iter()
            .map(|mut peer| {
                if let Some(load) = &mut peer.load {
                    load.quota =
                        agent.pull_step_quota(&peer.id, ctx.run_id.as_deref(), &step.id, branch);
                }
                peer
            })
            .collect(),
        None => peers,
    };
    // A plan step goes only where its folder can start it now (#1286).
    let folders = gate_folders.then(|| folder_uses(agent, step, ctx, &peers));
    // Not on a member about to be away, if another can take it (#1943).
    let absences = agent.usual_absences();
    let now = crate::runs::unix_now();
    let leaving = super::absences::leaving(
        step,
        &peers,
        squads,
        history,
        &absences,
        now,
        &chrono::Local,
    );
    // Never on a member whose machine isn't company-managed, for work that stays on managed
    // machines (#2311).
    let recipients = own.clone().unwrap_or_else(|| fresh_recipients(agent, ctx));
    let kept_off = super::managed::kept_off(step, &peers, squads, &recipients, carries);
    let choose = |refusal: &dyn Fn(&PeerInfo) -> Option<String>| {
        super::managed::around(step, &peers, squads, &kept_off, |peers| {
            super::absences::around(peers, &leaving, |peers| {
                choose_peer_with(
                    step,
                    peers,
                    squads,
                    &loads.by_peer,
                    &loads.pending_by_machine,
                    heavy,
                    maker,
                    history,
                    agent.machine_id().as_deref(),
                    agent.work_off(),
                    &agent.upgrade_drains(),
                    holder,
                    folders.as_ref(),
                    refusal,
                )
            })
        })
    };
    // A fan-in that ran out of time goes to another machine than its light model's try, if a
    // member there can take it (#3830).
    let elsewhere = moved_to_code_model(step, ctx).and_then(|escalated| {
        let refusal = |peer: &PeerInfo| {
            route_refusal(peer).or_else(|| {
                (escalated.ran_on(peer)).then(|| format!("{} ran out of time there", step.id))
            })
        };
        choose(&refusal).ok()
    });
    // One that goes on from unfinished work goes where it can, if a member can (#4837). Its
    // check staying independent comes first: if only the work's maker can, any other member that
    // may check it does (#4923).
    let goes_on = || {
        let work = super::left_work::handed_on(ctx, step)?;
        let refusal = |peer: &PeerInfo| {
            route_refusal(peer).or_else(|| {
                (peer.name != work.peer)
                    .then(|| super::left_work::refusal(peer, step))
                    .flatten()
            })
        };
        choose(&refusal)
            .ok()
            .filter(|choice| maker != Some(choice.peer.name.as_str()))
    };
    let chosen = match elsewhere.or_else(goes_on) {
        Some(choice) => Ok(choice),
        None => choose(&route_refusal),
    };
    // Every member that could take it is full: another member's Dev Box is woken, while its
    // work waits for a member, not for a step that fails now (#886), nor for a check.
    if !wakes {
        return chosen;
    }
    super::devbox_waits::with_squad_wake(chosen, || {
        super::devbox_waits::squad_wake(
            agent,
            step,
            squads,
            &peers,
            &kept_off,
            folders.as_ref(),
            route.map(|route| &route.tried),
            &recipients,
            carries,
            &route_refusal,
        )
    })
}

/// Squad `step`'s escalation, if this automatic resume runs it on the plan's code model as it
/// ran out of time on its light one (#3830).
fn moved_to_code_model<'a>(step: &Step, ctx: &'a RunContext) -> Option<&'a super::Escalation> {
    let squad = matches!(step.target, Target::Squad(_));
    (ctx.resume.escalated.get(&step.id)).filter(|escalated| squad && escalated.stays.is_none())
}

/// Why placement leaves `peer`, though connected, out of where `step` may go, besides the work
/// it handed down and the members the step tried (#2400): a step an automatic resume runs again
/// doesn't go back to the member it stopped on, nor to one that would turn its model down, and
/// one that goes on from the work its last member kept (`kept`) goes only where its model runs,
/// the work's patch applies and, as `recipients` say, the work's Microsoft 365 labels may go.
fn left_out(
    step: &Step,
    peer: &PeerInfo,
    ctx: &RunContext,
    kept: Option<&KeptWork>,
    recipients: Option<&Recipients>,
) -> Option<String> {
    let avoid = ctx.resume.avoid.get(&step.id);
    if avoid == Some(&peer.name) {
        return Some(format!(
            "this automatic resume doesn't send it back to {}, where it stopped",
            peer.name
        ));
    }
    if (avoid.is_some() || kept.is_some() || moved_to_code_model(step, ctx).is_some())
        && let Some(why) = turned_down(peer, step)
    {
        return Some(why);
    }
    let work = kept?;
    let folder = step.share.as_deref().unwrap_or(crate::shares::DATA_SHARE);
    if work.patch.is_some() && !edits_in_worktrees(peer, folder) {
        return Some(format!(
            "its kept work needs edit access in a folder shared with --worktrees; '{folder}' on \
             {} isn't",
            peer.name
        ));
    }
    recipients?.refusal_for_labels(step, &work.labels, &peer.name, &peer.id)
}

/// Whether a task `peer` runs in its `folder` works in a worktree this agent may edit: only
/// there does it apply earlier work.
pub(super) fn edits_in_worktrees(peer: &PeerInfo, folder: &str) -> bool {
    peer.shares.iter().any(|share| {
        share.name == folder
            && share.worktrees
            && share.access >= crate::llm::Access::WorkspaceWrite
    })
}

/// Why `peer` would turn `step` down for its model or reasoning effort, as [`admits_step`] says
/// it would, in the plan check's words: "model=gpt-5 would be refused for copilot: w1 allows
/// only claude-opus-4.5".
fn turned_down(peer: &PeerInfo, step: &Step) -> Option<String> {
    if admits_step(peer, step) {
        return None;
    }
    let choice = crate::models::choice(&peer.models, step.provider);
    let (asked, allowed) = match step.model.as_deref().filter(|model| !choice.allows(model)) {
        Some(model) => (format!("model={model}"), &choice.allowed),
        None => (
            format!("effort={}", step.effort.as_deref().unwrap_or_default()),
            &choice.efforts,
        ),
    };
    Some(format!(
        "{asked} would be refused for {}: {} allows only {}",
        step.provider,
        peer.name,
        allowed.join(", ")
    ))
}

/// How busy each of `peers`' folder for `step` is (#1286), by peer: the boss's own tasks
/// there besides `step`'s own count, by name.
fn folder_uses(
    agent: &Agent,
    step: &Step,
    ctx: &RunContext,
    peers: &[PeerInfo],
) -> HashMap<String, FolderUse> {
    let Some(folder) = step.share.as_deref() else {
        return HashMap::new();
    };
    peers
        .iter()
        .filter_map(|peer| {
            let own = own_tasks_in(agent, peer.id, folder, ctx, &step.id);
            Some((peer.name.clone(), folder_use(step, peer, &own)?))
        })
        .collect()
}

/// The boss's tasks in `peer`'s folder `folder` (#1286), by name, but for step `step` of
/// this run.
pub(super) fn own_tasks_in(
    agent: &Agent,
    peer: EndpointId,
    folder: &str,
    ctx: &RunContext,
    step: &str,
) -> Vec<String> {
    agent
        .tasks_in_folder(peer, folder)
        .iter()
        .filter(|origin| origin.run != ctx.run_id || origin.step.as_deref() != Some(step))
        .map(origin_name)
        .collect()
}

pub(super) fn checked_work_maker<'a>(
    plan: &Plan,
    step: &Step,
    states: &'a BTreeMap<String, StepState>,
) -> Option<&'a str> {
    checked_step(plan, step)?;
    made_by(step, states)
}

/// The peer that made the work `step` applies, as that step's finished state
/// in `states` says: none for a fan-in, whose work several steps made (#2309).
pub fn made_by<'a>(step: &Step, states: &'a BTreeMap<String, StepState>) -> Option<&'a str> {
    let [applied] = step.apply.as_slice() else {
        return None;
    };
    match states.get(applied)? {
        StepState::Done { peer, .. } => Some(peer),
        _ => None,
    }
}

/// The member of squad `squad` a task on its own goes to, as a plan step on `#squad`
/// would: the least busy online member that can run it (its provider, folder, checks
/// and MCP servers; those that allow its model first), none of those in `tried`. Unlike
/// a plan step, it doesn't weigh how the members' checks did in the boss's evidence runs.
pub fn squad_member(
    agent: &Agent,
    squads: &SquadStore,
    squad: &str,
    task: &LlmTask,
    tried: &HashSet<String>,
) -> Result<PeerInfo> {
    Ok(squad_choice(agent, squads, squad, task, tried)?.peer)
}

/// A standalone squad task's member and the reason when machine load changes the pick. A task
/// with images goes only to a member that takes them (see [`squad_choice_with`]). One in a work
/// repository's folder, by the owner's work accounts too, or with Microsoft 365 content or Work
/// IQ (`mcp=workiq`) goes only to a member on a company-managed machine (#2311). It is for a
/// task being sent: while every member that could take it is full, it wakes another member's
/// Dev Box (#886).
pub fn squad_choice(
    agent: &Agent,
    squads: &SquadStore,
    squad: &str,
    task: &LlmTask,
    tried: &HashSet<String>,
) -> Result<Choice> {
    squad_pick(
        agent,
        squads,
        squad,
        task,
        tried,
        !task.images.is_empty(),
        true,
    )
}

/// [`squad_choice`] as a check of where the task could go, which wakes no Dev Box: among the
/// members that take images with `task` (its provider and model, see [`Agent::takes_images`])
/// when `images`, the others refusing it, saying why.
pub fn squad_choice_with(
    agent: &Agent,
    squads: &SquadStore,
    squad: &str,
    task: &LlmTask,
    tried: &HashSet<String>,
    images: bool,
) -> Result<Choice> {
    squad_pick(agent, squads, squad, task, tried, images, false)
}

/// [`squad_choice`], among the members that take images with `task` when `images`, waking a
/// member's Dev Box only when `wakes`.
fn squad_pick(
    agent: &Agent,
    squads: &SquadStore,
    squad: &str,
    task: &LlmTask,
    tried: &HashSet<String>,
    images: bool,
    wakes: bool,
) -> Result<Choice> {
    let mut step = Plan::parse(&format!("task #{squad} using {} the task", task.provider))?
        .steps
        .remove(0);
    step.share = task.share.clone();
    step.checks = task.checks.clone();
    step.mcp = task.mcp.clone();
    step.model = task.model.clone();
    step.effort = task.effort.clone();
    step.read_only = task.read_only;
    // Which folders are work repositories' goes by the owner's work accounts too, as a plan
    // step's does (#2311).
    let ctx = RunContext {
        recipients: Recipients {
            work: agent.work_accounts(),
            ..Recipients::default()
        },
        ..RunContext::default()
    };
    let history = CheckHistory::default();
    let route = StepRoute {
        tried: tried.clone(),
        ..StepRoute::default()
    };
    let takes_images = |peer: &PeerInfo| {
        if !images {
            return None;
        }
        agent
            .takes_images(peer.id, task.provider, task.model.as_deref())
            .err()
            .map(|e| format!("{e:#}"))
    };
    pick_peer(
        agent,
        &step,
        squads,
        &ctx,
        Some(&route),
        None,
        &history,
        &[],
        None,
        None,
        false,
        wakes,
        // Work IQ is Microsoft 365 content, which its model reads there (#2311).
        &super::managed::Carries {
            own: false,
            m365: !task.m365.is_empty() || step.uses_workiq_tools(),
            work: None,
        },
        takes_images,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_squad_step_that_has_not_been_handed_on_can_continue_stopped_work() {
        let stopped = Ok(Delivered {
            stopped: Some("the model ran out of time".into()),
            patch: Some("kept diff".into()),
            ..Delivered::default()
        });
        let failed_check = Ok(Delivered {
            output: "check failed: assertion failed".into(),
            patch: Some("kept diff".into()),
            ..Delivered::default()
        });
        for squad in ["devs", "any"] {
            let plan = Plan::parse(&format!("work #{squad} do it")).unwrap();
            let step = &plan.steps[0];
            assert!(matches!(
                step_move(step, &stopped, false),
                Some(StepMove::Stopped { result, why: "the model ran out of time" })
                    if result.patch.as_deref() == Some("kept diff")
            ));
            assert!(step_move(step, &stopped, true).is_none());
            assert!(step_move(step, &failed_check, false).is_none());
        }
        let named = Plan::parse("work @worker do it").unwrap();
        assert!(step_move(&named.steps[0], &stopped, false).is_none());
    }

    /// Issue #4837: a task taken up again after a restart says with its progress that it started
    /// over. The run's retries hear that from the report itself, so its result, which may come
    /// before the run takes the report in, finds it said.
    #[tokio::test]
    async fn a_rejoined_task_says_that_it_started_over_before_its_result() {
        use crate::plan::testing::boss_with;
        use crate::plan::{CutWork, How, Retries};
        let refusing = r#"{ "name": "w", "trust": { "own": true },
            "hello": { "capabilities": ["copilot"],
                       "shares": [{ "name": "app", "access": "workspace-write" }] },
            "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 2 }],
            "steps": { "a": { "progress": { "phase": "running", "text": "Starting over",
                                            "patch_refused": "it conflicts" } } } }"#;
        let agent = boss_with(refusing).await;
        let plan = Plan::parse("a @w:app timeout=1h Build it").unwrap();
        let mut resumed = Retries::default();
        let work = CutWork {
            peer: "gone".into(),
            task_id: Some(7),
            edits: 1,
            ..CutWork::default()
        };
        resumed.take_up(&plan.steps[0], work);
        let retries = RunRetries::new(resumed);
        let sent = serde_json::from_value(serde_json::json!({
            "peer": "w",
            "peer_id": agent.peers()[0].id,
            "task_id": 900_010,
            "kind": "task",
            "task": LlmTask::new(crate::llm::Provider::Copilot, "Build it").in_share("app"),
            "origin": { "run": "run-1", "step": "a" },
        }))
        .unwrap();
        // The run takes in no report yet.
        let (progress, _waiting) = tokio::sync::mpsc::unbounded_channel();
        let (_, work) = rejoin(
            &agent,
            sent,
            None,
            &progress,
            &crate::retro::Trace::default(),
            &crate::run_ledger::Ledger::default(),
            &retries,
            "a",
            None,
            None,
            None,
            &StepClock::at_member(None),
            None,
        );
        let work = tokio::spawn(work);
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            while retries.now().goes_on["a"].how != How::Over {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the retries hear it");
        work.abort();
        agent.shutdown().await;
    }

    /// Issue #2266: a squad step that waited long on office's machine moves only to a member on
    /// another machine with a free slot in its task budget: not to office2, on office's machine,
    /// nor to devbox once devbox2, on devbox's machine, reports that machine at its budget,
    /// though devbox's own last report says it has a free slot.
    #[test]
    fn a_step_held_long_on_its_machine_never_moves_to_a_machine_at_its_task_budget() {
        use crate::plan::testing::{checked_peers, machine_with};
        let mut peers = checked_peers(&["office", "office2", "devbox", "devbox2"]);
        for (peer, id) in peers.iter_mut().zip(["e55d7401", "e55d7401", "far", "far"]) {
            let mut machine = machine_with(id, (12, 16), (400, 500), 10);
            machine.task_budget = Some(1);
            peer.machine = Some(machine);
        }
        let held = Some("e55d7401");
        assert!(moves_off_machine(held, &peers[2], &peers));
        assert!(!moves_off_machine(held, &peers[1], &peers));
        peers[3].machine.as_mut().unwrap().tasks_running = 1;
        assert!(!moves_off_machine(held, &peers[2], &peers));
    }

    /// Move to… (#1050): a moved step goes where it was moved, and the pull request step that
    /// opens its branch goes to the peer that made it, once it has; a step that wasn't moved
    /// keeps its own target.
    #[test]
    fn a_moved_steps_pull_request_step_follows_the_peer_that_made_its_branch() {
        let plan = Plan::parse("build @w1:app Build it\nship after build pr @w1:app").unwrap();
        let (build, ship) = (&plan.steps[0], &plan.steps[1]);
        let done = |peer: &str| StepState::Done {
            peer: peer.into(),
            output: "built".into(),
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let w = |name: &str| Target::Peer(name.into());
        let mut states = BTreeMap::new();
        let none = Moves::new();
        assert_eq!(routed(&plan, build, &none, &states).target, w("w1"));
        let to_w2 = Moves::from([("build".to_owned(), w("w2"))]);
        assert_eq!(routed(&plan, build, &to_w2, &states).target, w("w2"));
        assert_eq!(
            routed(&plan, ship, &to_w2, &states).target,
            w("w1"),
            "not made yet"
        );
        states.insert("build".to_owned(), done("w2"));
        assert_eq!(routed(&plan, ship, &to_w2, &states).target, w("w2"));
        let to_squad = Moves::from([("build".to_owned(), Target::Squad("any".into()))]);
        states.insert("build".to_owned(), done("w3"));
        assert_eq!(routed(&plan, ship, &to_squad, &states).target, w("w3"));
        assert_eq!(routed(&plan, ship, &none, &states).target, w("w1"));
    }

    /// Issue #3830: a fan-in moved to the code model as it ran out of time on w1 goes to
    /// another member than w1 where one takes that model, else to w1; without the escalation
    /// it goes to w1, its squad's first member.
    #[tokio::test]
    async fn a_fan_in_moved_to_the_code_model_prefers_another_member_than_its_light_try() {
        let peer = |name: &str, allowed: &str| {
            format!(
                r#"{{ "name": "{name}",
                     "hello": {{ "capabilities": ["copilot"],
                                 "shares": [{{ "name": "app", "access": "workspace-write",
                                               "worktrees": true }}],
                                 "models": {{ "copilot": {{ "allowed": [{allowed}] }} }} }},
                     "messages": [{{ "type": "load", "running": 0, "queued": 0, "slots": 2 }}] }}"#
            )
        };
        let picked = async |w2_allows: &str, escalated: bool| {
            let both = [peer("w1", r#""light", "big""#), peer("w2", w2_allows)].join(",");
            let agent = crate::plan::testing::boss_with(&both).await;
            tokio::time::timeout(std::time::Duration::from_secs(60), async {
                while agent.peers().iter().filter(|p| p.load.is_some()).count() < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("both stand-ins connect");
            let plan = Plan::parse("join #devs:app model=big Join them").unwrap();
            let mut squads = SquadStore::default();
            squads.set("devs", vec!["w1".into(), "w2".into()]).unwrap();
            let mut ctx = RunContext::default();
            if escalated {
                let escalation = crate::plan::Escalation {
                    light: "light".into(),
                    code: "big".into(),
                    stays: None,
                    peer: Some("w1".into()),
                    machine: None,
                };
                ctx.resume.escalated.insert("join".into(), escalation);
            }
            let choice = pick_peer(
                &agent,
                &plan.steps[0],
                &squads,
                &ctx,
                None,
                None,
                &CheckHistory::default(),
                &[],
                None,
                None,
                false,
                false,
                &crate::plan::managed::Carries::default(),
                |_| None,
            );
            let name = choice.unwrap().peer.name;
            agent.shutdown().await;
            name
        };
        assert_eq!(picked(r#""light", "big""#, false).await, "w1");
        assert_eq!(picked(r#""light", "big""#, true).await, "w2");
        assert_eq!(picked(r#""light""#, true).await, "w1");
    }

    /// PIN-2 (#2400): a step pinned to w1, connected, that placement leaves out for something
    /// other than its connection says why: w1's folder can't take the work the step's last
    /// member kept (it isn't shared with worktrees), w1 would refuse the model of a step that
    /// goes on from kept work, or an automatic resume doesn't send the step back to w1, where it
    /// stopped. It never says that w1 isn't connected, which the run takes for a machine stop.
    #[tokio::test]
    async fn a_step_pinned_to_a_connected_peer_placement_leaves_out_says_why() {
        let agent = crate::plan::testing::boss_with(
            r#"{ "name": "w1", "trust": { "own": true },
                 "hello": { "capabilities": ["copilot"],
                            "shares": [{ "name": "app", "access": "workspace-write" }],
                            "models": { "copilot": { "allowed": ["claude-opus-4.5"] } } },
                 "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 2 }] }"#,
        )
        .await;
        let plan =
            Plan::parse("review @w1:app Review it\ncheck @w1:app model=gpt-5 Check it").unwrap();
        let (review, check) = (&plan.steps[0], &plan.steps[1]);
        let pick = |step: &Step, ctx: &RunContext, route: Option<&StepRoute>| {
            pick_peer(
                &agent,
                step,
                &SquadStore::default(),
                ctx,
                route,
                None,
                &CheckHistory::default(),
                &[],
                None,
                None,
                false,
                false,
                &crate::plan::managed::Carries::default(),
                |_| None,
            )
        };
        let plain = RunContext::default();
        assert_eq!(pick(review, &plain, None).unwrap().peer.name, "w1");
        let own = &Plan::parse("answer @w1:app pin=own Answer it")
            .unwrap()
            .steps[0];
        assert_eq!(pick(own, &plain, None).unwrap().peer.name, "w1");
        let kept = |patch: Option<&str>| StepRoute {
            kept: Some(KeptWork {
                by: crate::plan::Maker::of("w1", None, false),
                patch: patch.map(Into::into),
                labels: Vec::new(),
            }),
            ..StepRoute::default()
        };
        let (patched, unpatched) = (kept(Some("diff --git a/notes.md b/notes.md")), kept(None));
        let mut resumed = RunContext::default();
        resumed.resume.avoid.insert("review".into(), "w1".into());
        for (step, ctx, route, why) in [
            (
                review,
                &plain,
                Some(&patched),
                "its kept work needs edit access in a folder shared with --worktrees; 'app' on \
                 w1 isn't",
            ),
            (
                check,
                &plain,
                Some(&unpatched),
                "model=gpt-5 would be refused for copilot: w1 allows only claude-opus-4.5",
            ),
            (
                review,
                &resumed,
                None,
                "this automatic resume doesn't send it back to w1, where it stopped",
            ),
        ] {
            let error = pick(step, ctx, route).unwrap_err();
            assert_eq!(format!("{error:#}"), why);
            assert!(!error.is::<PeerGone>(), "{error:#}");
        }
        // Another person's by the allowlist as it is when the step is sent (#3053).
        let trusted = agent.trusted();
        let mut others = trusted.get_by_name("w1").unwrap().clone();
        others.own = false;
        let w1 = others.id;
        agent.allow(others);
        assert_eq!(
            format!("{:#}", pick(own, &plain, None).unwrap_err()),
            "w1 isn't your own peer, and pin=own keeps the step on one of yours"
        );
        assert_eq!(pick(review, &plain, None).unwrap().peer.name, "w1");
        // The owner's own as the plan started, but not by their profile as it is now.
        let mut changed = RunContext::default();
        changed.recipients.own.peers.push(w1);
        assert_eq!(pick(own, &changed, None).unwrap().peer.name, "w1");
        let home = tempfile::tempdir().unwrap();
        changed.owner_profile =
            Some(crate::profile::Profile::open_in(home.path(), "alice").unwrap());
        assert_eq!(
            format!("{:#}", pick(own, &changed, None).unwrap_err()),
            "w1 isn't your own peer, and pin=own keeps the step on one of yours"
        );
        agent.shutdown().await;
    }

    /// A step for `@w1` goes to the peer that has that name now, on a new key, after the one
    /// that had it was removed from the allowlist (#4420).
    #[tokio::test]
    async fn a_step_goes_to_the_new_peer_that_has_a_removed_peers_name() {
        use std::time::Duration;
        let stand_in = |name: &str| {
            format!(
                r#"{{ "name": "{name}",
                     "hello": {{ "capabilities": ["copilot"],
                                 "shares": [{{ "name": "app", "access": "workspace-write" }}] }},
                     "messages": [{{ "type": "load", "running": 0, "queued": 0, "slots": 2 }}] }}"#
            )
        };
        let agent = crate::plan::testing::boss_with(&stand_in("w1")).await;
        assert!(agent.remove_trusted("w1"));

        let text = format!(r#"{{ "peers": [{}] }}"#, stand_in("reinstalled"));
        let again = crate::test_peers::TestPeers::parse(&text).unwrap();
        let mut entry = again.trusted().unwrap().remove(0);
        entry.name = "w1".into();
        let new = entry.id;
        agent.allow(entry);
        again.connect(&agent).await.unwrap();
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let peers = agent.peers();
                if peers.len() == 1 && peers[0].id == new && peers[0].load.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the removed peer leaves and the new one connects");

        let plan = Plan::parse("review @w1:app Review it").unwrap();
        let choice = pick_peer(
            &agent,
            &plan.steps[0],
            &SquadStore::default(),
            &RunContext::default(),
            None,
            None,
            &CheckHistory::default(),
            &[],
            None,
            None,
            false,
            false,
            &crate::plan::managed::Carries::default(),
            |_| None,
        );
        assert_eq!(choice.unwrap().peer.id, new);
        agent.shutdown().await;
    }
}
