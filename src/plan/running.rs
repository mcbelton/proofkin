//! Running a plan: starting it, and the run loop that sends its steps, waits for their results
//! and keeps what each step waits for meanwhile.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use super::answers;
use super::checking::{
    copilot_version_note, description_version_note, labels_warning, preflight, same_peer_note,
    supersedes_version_note, work_item_version_note,
};
use super::controls::{
    MoveAsk, Moves, RunCancellation, StepMoved, StepStopped, Stop, ended_to_start_again,
    hand_over_channel, keep_handover, move_after_attempts, moved_takeover, stops_to_move,
    unless_stopped,
};
use super::conventions::Linked;
use super::fan_in;
use super::finished_runs::base_patch;
use super::forecast::running_heavy;
use super::holder_waits::{
    Elsewhere, HolderWaits, Look, Patience, Presence, about_to_take, awaiting_upgrade,
    disconnected, fails, holder_of, other_makes, patience, presence,
};
use super::left_work::{self, Started, Taking, taking_left};
use super::live_squads::LiveSquads;
use super::m365::{
    apply_changes, ask_workiq, change_previews, evidence_labels, m365_refusal, proposal_problem,
    result_labels, search_work, sent_labels, signed_changes, with_actual_labels,
};
use super::placement::{
    BRANCH_HERE, FolderWait, FullMachine, IndependentWait, ModelWait, UpgradeHold, add_note,
    folder_queue_card, no_shell, pause_wait, queued_folder, signed_out, still_branch_here,
    waits_for_member,
};
use super::priority::RunLine;
use super::prompts::{Earlier, NOT_DONE_NOTE, approval_text, issue_section, step_prompt_with};
use super::pull_requests::{
    ApprovalNews, PullRequestRoutes, branch_holder, changes_wait, delegated_review, left_to_ci,
    note_finished, plan_checks, pr_ask, pr_branch, pr_branch_sources, pr_commit, pr_description,
    pr_sources, reviewers_for, round_provider, round_signed_out, signed_out_members, signoff_steps,
    sources_rely_on_ci, with_round_provider,
};
use super::release_bump::may_open;
use super::releases;
use super::remakes;
use super::restarts::{KeptClocks, Restarts, clock_again};
use super::retry_now::{self, CutWork};
use super::review_fixes::{self, FIX_ROUNDS};
use super::rework::{
    Rework, changes_asked, choose_approver, redoable, review_note, rework_progress, rework_targets,
    rework_text,
};
use super::round_moves::{
    RoundMember, RoundMove, RoundWaits, cant_move, not_handed_on, noted, round_left_out,
    round_move, round_on, round_squad,
};
use super::routing::{
    StepMove, Work, cant_take_up, checked_work_maker, fresh_recipients, gone_peer, gone_wait,
    held_by_machine, movable, moves_off_machine, own_recipients, own_tasks_in, pausing_rounds,
    pick_peer, queue_full_wait, rejoin, routed, shift_left_out, shift_reason, step_move,
    unless_moved, within_pauses,
};
use super::sharing::{Gate, Receiver, Shares, kept_note};
use super::step_clock::{StepClock, TimeoutResumes};
use super::upgrade_rounds::{
    ROUND_DRAIN_LOOK, RoundDrains, cant_hand_on, drain_left_out, drained, hand_on, left_out,
    unnoted, waited,
};
use super::{
    AvailabilityStep, DEFAULT_CHANGE_ROUNDS, Fallback, KeptWork, Maker, Plan, Recipients,
    RunContext, SentStep, SentWork, SquadStore, Step, StepRoute, StepState, Target, WorkLog,
    ancestors, merge_queue, merges, notices, peer_approvals, peer_reviews, save_knowledge,
    work_context,
};
use crate::agent::{Agent, Delivered, PeerGone, PeerInfo, PeerPaused, RunSection};
use crate::check_history::CheckHistory;
use crate::evidence::Evidence;
use crate::knowledge::{KnowledgeBase, union_labels};
use crate::llm::{LlmTask, TakenUp};
use crate::project::StepRepo;
use crate::protocol::{
    ControlOrigin, ControlState, ControlStatus, Origin, Phase, Progress, Rank, Waiting,
};
use crate::run_ledger::{Reason, TaskEnd};
use crate::workiq::changes;
use crate::workiq::context::WorkContext;
use crate::workiq::notice::{Notifier, SignOff};

/// A plan checked and ready to run as `profile`'s agent (see [`start`]).
pub struct ReadyRun {
    text: String,
    schedule: Option<String>,
    plan: Plan,
    ready: Plan,
    squads: SquadStore,
    kb: KnowledgeBase,
    recipients: Recipients,
    profile: crate::profile::Profile,
    work: Option<Arc<dyn WorkContext>>,
    notices: Option<Arc<Notifier>>,
}

/// Checks plan `text` as `/plan` and the web UI do (preflight against connected
/// peers, folders, checks, MCP servers, squads, knowledge and skills) and prepares
/// it; fails with every problem if it can't run now.
pub fn start(agent: &Agent, profile: &crate::profile::Profile, text: &str) -> Result<ReadyRun> {
    let plan = Plan::parse(text)?;
    let peers = agent.peers();
    let squads = agent.squads(profile);
    let repos = crate::tracker::work_repositories(profile, &plan, &peers, &squads);
    crate::tracker::check_plan(profile, &plan, &repos)?;
    let kb = profile.knowledge();
    let skills = profile.skills();
    let recipients = Recipients::of(agent, profile);
    let errors: Vec<String> = preflight(&plan, &peers, &squads, &kb, &skills, &recipients)
        .into_iter()
        .filter(|p| p.error)
        .map(|p| match p.step {
            Some(step) => format!("step {step}: {}", p.message),
            None => p.message,
        })
        .collect();
    if !errors.is_empty() {
        bail!("{}", errors.join("; "));
    }
    let ready = plan.prepare(&kb, &skills)?;
    let work = work_context(profile, &plan)?;
    let notices = notices(profile, &plan);
    Ok(ReadyRun {
        text: text.to_owned(),
        schedule: None,
        plan,
        ready,
        squads,
        kb,
        recipients,
        profile: profile.clone(),
        work,
        notices,
    })
}

impl ReadyRun {
    /// Prepare a scheduled run without the web UI, keeping its origin for the evidence record.
    pub fn for_schedule(
        agent: &Agent,
        profile: &crate::profile::Profile,
        schedule: &crate::schedule::Schedule,
    ) -> Result<Self> {
        let mut ready = start(agent, profile, &schedule.plan)?;
        ready.schedule = Some(schedule.name.clone());
        Ok(ready)
    }

    /// Runs it (tracked on GitHub if the profile has a tracker), then saves its
    /// evidence record and the knowledge its verified steps produced. Returns the run
    /// (saved unless saving failed, which is printed, like tracking problems).
    ///
    /// It isn't kept for a restart, as the web UI's runs are: a restart would lose all of it,
    /// so it holds this agent busy from start to end (see [`run_plan_reporting`], #1800).
    pub async fn run(
        self,
        agent: &Agent,
        on_update: impl FnMut(&str, &StepState),
    ) -> crate::runs::RunRecord {
        on_heap(|| self.run_whole(agent, on_update)).await
    }

    /// [`Self::run`]'s work, which that keeps on the heap: what a run holds from start to end
    /// is large (#4474).
    async fn run_whole(
        self,
        agent: &Agent,
        mut on_update: impl FnMut(&str, &StepState),
    ) -> crate::runs::RunRecord {
        let _work = agent
            .work_in_progress(crate::agent::WorkKind::PlanRun)
            .await;
        let _awake = agent.plan_in_progress();
        let started = crate::runs::unix_now();
        let run_id = crate::runs::new_run_id();
        let peers = agent.peers();
        let repos =
            crate::tracker::work_repositories(&self.profile, &self.plan, &peers, &self.squads);
        let info = crate::tracker::PlanInfo {
            text: Some(self.text.clone()),
            started: Some(started),
            repos,
            ..crate::tracker::PlanInfo::default()
        };
        let cancellation = RunCancellation::default();
        // Made on the heap, as what it awaits below, to keep it out of this function's stack
        // frame (see [`on_heap`]).
        let tracking = match on_heap(|| {
            crate::tracker::start(&self.profile, &self.plan, &run_id, agent.name(), &info)
        })
        .await
        {
            Ok(tracking) => tracking,
            // The privacy guard refused it: none of its steps runs.
            Err(e) if crate::tracker::refused(&e).is_some() => {
                eprintln!("the run was refused: {e:#}");
                cancellation.request(crate::tracker::REFUSED_BY);
                None
            }
            Err(e) => {
                eprintln!("the run isn't tracked: {e:#}");
                None
            }
        };
        if let Some(t) = &tracking {
            for line in t.tracked.describe() {
                eprintln!("{line}");
            }
        }
        let ctx = RunContext {
            run_id: Some(run_id.clone()),
            repos: info.repos.clone(),
            chain: Vec::new(),
            issues: tracking
                .as_ref()
                .map(|t| t.refs.clone())
                .unwrap_or_default(),
            issue_texts: tracking
                .as_ref()
                .map(|t| t.texts.clone())
                .unwrap_or_default(),
            recipients: self.recipients.clone(),
            work_context: self.work.clone(),
            work_log: WorkLog::default(),
            notices: self.notices.clone(),
            retro: crate::retro::Trace::new(&self.plan),
            // Where its steps' time, tokens and retries go, kept beside its record (#2267).
            ledger: crate::run_ledger::Ledger::open(&self.profile.runs_dir(), &run_id, None),
            owner_profile: Some(self.profile.clone()),
            cancellation,
            // Its tasks wait in their members' queues at its priority (#1839).
            order: super::RunOrder::new(
                None,
                self.plan.priority(),
                started.saturating_mul(1000),
                super::Order::default(),
            ),
            ..RunContext::default()
        };
        if let Some(t) = &tracking {
            ctx.ledger.tracked(&t.tracked);
        }
        let states = run_plan_with(agent, &self.squads, &self.ready, &ctx, |step, state| {
            if let Some(t) = &tracking {
                t.update(step, state);
            }
            on_update(step, state);
        })
        .await;
        let mut run = crate::runs::RunRecord::new(
            agent.name(),
            &agent.id().to_string(),
            &self.text,
            &self.plan,
            &states,
            started,
        );
        run.id = run_id;
        if let Some(name) = self.schedule {
            run.via = Some(crate::schedule::VIA.into());
            run.schedule = Some(name);
        }
        run.peer_ids = crate::runs::peer_ids(agent);
        run.workiq = ctx.work_log.records();
        // Kept even when nothing is held, so its resume doesn't fall back to the audit log.
        run.holds = Some(super::RunHolds::of(&ctx.pauses.now()));
        let snapshot = ctx.retries.now();
        run.keep_retries(&snapshot);
        run.retries = snapshot;
        if let Some(t) = tracking {
            let known = t.tracked.problems.len();
            let tracked = on_heap(|| t.finish(&run)).await;
            for problem in tracked.warnings(known) {
                eprintln!("tracker: {problem}");
            }
            run.tracked = Some(tracked);
        }
        if let Err(e) = run.save(&self.profile.runs_dir()) {
            eprintln!("could not save the run: {e:#}");
        }
        ctx.ledger.finish(&run);
        save_knowledge(
            &self.kb,
            &with_actual_labels(&self.plan, &ctx.work_log),
            &states,
            &run.id,
        );
        on_heap(|| {
            crate::retro::finish(
                agent.local_executor(),
                &self.profile,
                &self.ready,
                &ctx.retro,
                &mut run,
                |line| eprintln!("{line}"),
            )
        })
        .await;
        on_heap(|| {
            crate::repo_lessons::finish(
                agent.local_executor(),
                &self.profile,
                &self.ready,
                &ctx.lessons,
                &run,
                |line| eprintln!("{line}"),
            )
        })
        .await;
        run
    }
}

/// [`start`] then [`ReadyRun::run`].
pub async fn execute(
    agent: &Agent,
    profile: &crate::profile::Profile,
    text: &str,
    on_update: impl FnMut(&str, &StepState),
) -> Result<crate::runs::RunRecord> {
    let ready = start(agent, profile, text)?;
    let run = Box::new(on_heap(|| ready.run(agent, on_update)).await);
    on_heap(|| crate::tracker::close_what_ended(profile, &run)).await;
    Ok(*run)
}

/// Runs `plan` with `agent`, reporting every state change to `on_update`, and
/// returns each step's final state. Dropping the future cancels running steps.
pub async fn run_plan(
    agent: &Agent,
    squads: &SquadStore,
    plan: &Plan,
    on_update: impl FnMut(&str, &StepState),
) -> BTreeMap<String, StepState> {
    // The run's context is large: it goes on the heap with the run that borrows it (#4474).
    on_heap(|| async move {
        let ctx = RunContext::default();
        run_plan_with(agent, squads, plan, &ctx, on_update).await
    })
    .await
}

/// How often a step its peer refused while installing an upgrade is sent again while the
/// peer stays connected on the same release (its install may have failed).
const UPGRADE_RETRY: Duration = Duration::from_secs(5);

/// How long a cancelled run waits for the peers told to stop its steps to answer that they
/// stopped, its steps saying Cancelling… meanwhile (#2620), before it ends without them.
const STOP_CONFIRM_WAIT: Duration = Duration::from_secs(20);

/// A step its peer refused while it installs a Proofkin upgrade (#1264): it waits for the
/// peer to come back, up to the grace a lost connection gets, and is then sent again.
struct UpgradeWait {
    peer: String,
    grace: Duration,
    /// The release the peer said it runs when it refused, and when.
    release: Option<String>,
    refused: std::time::Instant,
    /// Ends once `grace` of awake time has passed (see [`crate::awake`]).
    timer: tokio::task::JoinHandle<()>,
}

impl UpgradeWait {
    fn new(peer: &str, grace: Duration) -> Self {
        Self {
            peer: peer.to_owned(),
            grace,
            release: None,
            refused: std::time::Instant::now(),
            timer: tokio::spawn(crate::awake::sleep(grace)),
        }
    }

    /// The peer refused it again, running `release`.
    fn refused(&mut self, release: Option<String>) {
        self.release = release;
        self.refused = std::time::Instant::now();
    }

    fn over(&self) -> bool {
        self.timer.is_finished()
    }

    /// What its card says meanwhile.
    fn waiting(&self) -> String {
        format!(
            "waiting for {} to finish installing a Proofkin upgrade; waiting up to {} s for it to come back",
            self.peer,
            self.grace.as_secs()
        )
    }

    /// Whether to send it again: the peer came back on another release, isn't connected
    /// (its step may go elsewhere, or waits on), or refused it a while ago.
    fn ready(&self, peers: &[PeerInfo]) -> bool {
        peers
            .iter()
            .find(|peer| peer.name == self.peer)
            .is_none_or(|peer| {
                peer.version != self.release || self.refused.elapsed() >= UPGRADE_RETRY
            })
    }

    /// The step's end when the peer didn't come back in time: a machine stop, which the boss
    /// resumes by itself.
    fn gave_up(&self) -> StepState {
        self.stopped("was installing a Proofkin upgrade")
    }

    fn stopped(&self, did: &str) -> StepState {
        let why = format!(
            "{} {did} and didn't come back within {} s",
            self.peer,
            self.grace.as_secs()
        );
        StepState::Failed {
            peer: Some(self.peer.clone()),
            error: why.clone(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: Some(why),
            judged: None,
        }
    }
}

impl Drop for UpgradeWait {
    fn drop(&mut self) {
        self.timer.abort();
    }
}

/// The steps whose peer went away while they waited for its upgrade (#4163), by step: each
/// waits on for the grace a lost connection gets, counted from when the peer went away.
#[derive(Default)]
struct UpgradeAways(HashMap<String, UpgradeWait>);

impl UpgradeAways {
    /// Whether step `id` waits on for `peer`, away now.
    fn waits(&mut self, id: &str, peer: &str, grace: Duration) -> bool {
        if self.0.get(id).is_none_or(|wait| wait.peer != peer) {
            self.0.insert(id.to_owned(), UpgradeWait::new(peer, grace));
        }
        !self.0[id].over()
    }

    /// The end of step `id`, whose peer didn't come back in time: a machine stop.
    fn gave_up(&mut self, id: &str) -> Option<StepState> {
        let wait = self.0.remove(id)?;
        Some(wait.stopped("went away while this step waited for its upgrade"))
    }

    /// When the peer that step `id` waited for went away, once it no longer waits for it here.
    fn left(&mut self, id: &str) -> Option<std::time::Instant> {
        self.0.remove(id).map(|wait| wait.refused)
    }
}

/// The first member's part of a handed-on step, kept even if the boss restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    peer: String,
    why: String,
}

impl Handoff {
    fn note(&self) -> String {
        format!("handed on: {} stopped: {}", self.peer, self.why)
    }

    fn prompt(&self, applied: bool) -> String {
        let stop = format!(
            "Another member ({}) worked on this and stopped: {}.",
            self.peer,
            self.why.trim_end_matches('.')
        );
        let next = if applied {
            "Its work is applied in your workspace: go on from it."
        } else {
            "It sent no patch of its work: go on with the task."
        };
        let stop = crate::boundary::wrap("squad member's stop reason", &stop);
        format!("{stop}\n{next}")
    }
}

/// `peer`, which did the work of `delivered`: by the endpoint ID that signed it, else by the one
/// it has on the allowlist now.
fn maker_of(agent: &Agent, peer: &str, delivered: &Delivered) -> Maker {
    let mut maker = Maker::of(peer, delivered.evidence.as_ref(), delivered.verified);
    if maker.id.is_none() {
        maker.id = agent.trusted().get_by_name(peer).map(|known| known.id);
    }
    maker
}

/// What `step` did on a peer before its provider's sign-in failed there (#4476), for the member
/// it goes to next: only signed work the next one can go on from. Files still in conflict
/// aren't, and a step that merges its sources' work starts again from them.
fn work_before_sign_out(
    agent: &Agent,
    step: &Step,
    peer: &str,
    result: &Result<Delivered>,
) -> Option<KeptWork> {
    let delivered = result
        .as_ref()
        .ok()
        .filter(|delivered| delivered.verified)?;
    let patch = delivered.patch.as_ref().filter(|patch| !patch.is_empty())?;
    let evidence = delivered.evidence.as_ref()?;
    let merged = evidence.git.as_ref().and_then(|git| git.merged.as_ref());
    let in_conflict = merged.is_some_and(|merged| !merged.conflicts.is_empty())
        || patch.lines().any(|line| line.starts_with("+<<<<<<< "));
    (!in_conflict && !step.fans_in()).then(|| KeptWork {
        by: maker_of(agent, peer, delivered),
        patch: Some(patch.clone()),
        labels: evidence_labels(evidence),
    })
}

/// How long a squad step waits on its member for the machine's memory, disk, processors or
/// task budget before it moves to another member.
const RESOURCE_WAIT_MOVE: Duration = Duration::from_secs(30 * 60);

/// Step `step`, tried again now (#2962), goes to `peer`, the member holding the work its
/// timeout cut short, while that member can take it, as a step the boss moved to a member of
/// its squad does; a pinned step goes to its peer anyway.
fn retry_on_member(
    plan: &Plan,
    step: &Step,
    targets: &Moves,
    states: &BTreeMap<String, StepState>,
    routes: &mut HashMap<String, StepRoute>,
    peer: String,
) {
    if let Target::Squad(squad) = &routed(plan, step, targets, states).target {
        routes.entry(step.id.clone()).or_default().member = Some(RoundMember {
            squad: squad.clone(),
            peer,
            drained_from: None,
            sign_in: None,
        });
    }
}

/// A squad step sent to a member, while it may wait there for the member's machine: since
/// when, why, and how to take it back so it moves (see [`unless_moved`]).
struct MachineWait {
    since: Option<std::time::Instant>,
    why: String,
    looked: Option<std::time::Instant>,
    mover: Option<tokio::sync::oneshot::Sender<String>>,
    /// Its peer said it started on it: it no longer moves (#1050).
    started: bool,
    /// A squad step: until its model starts, it moves to a member that can start it now,
    /// or when its member leaves the squad (#1286).
    squad: bool,
    /// When the boss last looked for where it could start now.
    shift_looked: Option<std::time::Instant>,
    /// Since when its peer says it is queued there, not for its machine.
    queued_since: Option<std::time::Instant>,
    /// Its peer's connection dropped, as its last report says (#1943).
    lost: bool,
}

/// Why a squad step whose model hadn't started on its member moved when that member's
/// connection dropped (#1943).
const LOST_BEFORE_START: &str = "its connection dropped before the step started there";

/// How often a squad step queued at a member looks for one that can start it now (#1286), and
/// a pull request step's round queued on its peer (#1670).
pub(super) const SHIFT_LOOK: Duration = Duration::from_secs(5);

/// How often the run looks again at the clock of a step whose task runs, to say on its card
/// how much of its timeout it has used (#1629).
const CLOCK_LOOK: Duration = Duration::from_secs(30);

impl MachineWait {
    fn new(mover: tokio::sync::oneshot::Sender<String>) -> Self {
        Self {
            since: None,
            why: String::new(),
            looked: None,
            mover: Some(mover),
            started: false,
            squad: false,
            shift_looked: None,
            queued_since: None,
            lost: false,
        }
    }

    /// Whether its peer said, for at least [`SHIFT_LOOK`], that it is queued there behind other
    /// work: for a free slot, of its own or in its machine's task budget (#1714), or for its
    /// folder (#1286), not for its machine's resources.
    fn queued(&self, now: std::time::Instant) -> bool {
        self.queued_since
            .is_some_and(|since| now.duration_since(since) >= SHIFT_LOOK)
    }

    /// Whether to look again for where this squad step could start now (#1286): until its
    /// model starts, every [`SHIFT_LOOK`].
    fn shift_due(&mut self, now: std::time::Instant) -> bool {
        let looked = self
            .shift_looked
            .is_some_and(|looked| now.duration_since(looked) < SHIFT_LOOK);
        if !self.may_shift() || looked {
            return false;
        }
        self.shift_looked = Some(now);
        true
    }

    fn may_shift(&self) -> bool {
        self.squad && !self.started && self.mover.is_some()
    }

    /// A wait for the machine starts (or goes on) with `progress` saying so, and ends with
    /// any other progress.
    fn saw(&mut self, progress: &Progress, now: std::time::Instant) {
        if held_by_machine(progress) {
            self.since.get_or_insert(now);
            self.why = progress.text.clone();
        } else {
            self.since = None;
            self.looked = None;
        }
        if progress.phase == Phase::Queued && !crate::resources::is_wait(&progress.text) {
            self.queued_since.get_or_insert(now);
        } else {
            self.queued_since = None;
        }
        if !matches!(
            progress.phase,
            Phase::Queued | Phase::PeerPaused | Phase::Reconnecting
        ) {
            self.started = true;
        }
        let lost = progress.phase == Phase::Reconnecting;
        if lost && !self.lost {
            // It looks at once for a member that can run it, not at its next look.
            self.shift_looked = None;
        }
        self.lost = lost;
    }

    fn waiting(&self) -> bool {
        self.since.is_some() && self.mover.is_some()
    }

    /// Whether the boss took the step back from its member, to move it.
    fn taken(&self) -> bool {
        self.mover.is_none()
    }

    /// Whether to look for another member now: after [`RESOURCE_WAIT_MOVE`], then at most
    /// once a minute while none can take it.
    fn due(&mut self, now: std::time::Instant) -> bool {
        let long = self
            .since
            .is_some_and(|since| now.duration_since(since) >= RESOURCE_WAIT_MOVE);
        let looked = self
            .looked
            .is_some_and(|looked| now.duration_since(looked) < Duration::from_secs(60));
        if !self.waiting() || !long || looked {
            return false;
        }
        self.looked = Some(now);
        true
    }

    /// Takes the step back from its member, to move it: what its card says.
    fn move_away(&mut self) -> bool {
        let why = format!(
            "it waited {} minutes for its machine: {}",
            RESOURCE_WAIT_MOVE.as_secs() / 60,
            self.why
        );
        self.move_away_with(why)
    }

    /// Takes the step back from its peer, unless it started there, saying `why` (#1050).
    fn take_back(&mut self, why: String) -> bool {
        !self.started && self.move_away_with(why)
    }

    fn move_away_with(&mut self, why: String) -> bool {
        self.mover
            .take()
            .is_some_and(|mover| mover.send(why).is_ok())
    }
}

/// The clocks of steps pinned to a peer with a fallback squad (`@peer or #squad`, #1050), or
/// that follow their folder's squad while their peer stays away (`away`, #1943): since when
/// each waits on its peer, for a free slot, resume or upgrade (a step in `away` only
/// while its peer is away, see [`super::away::peer_away`]).
#[derive(Default)]
struct PinWaits(HashMap<String, std::time::Instant>);

impl PinWaits {
    /// The steps whose wait on their peer reached their `move-after=` at `now` (with
    /// minutes of `minute`), with why they move; steps in `moved` already moved.
    fn due(
        &mut self,
        plan: &Plan,
        away: &HashMap<String, Fallback>,
        states: &BTreeMap<String, StepState>,
        moved: &Moves,
        now: std::time::Instant,
        minute: Duration,
    ) -> Vec<(String, Target, String)> {
        let mut due = Vec::new();
        for step in &plan.steps {
            let Target::Peer(peer) = &step.target else {
                continue;
            };
            let (fallback, follows) = match (&step.fallback, away.get(&step.id)) {
                (Some(fallback), _) => (fallback, false),
                (None, Some(fallback)) => (fallback, true),
                (None, None) => continue,
            };
            let waiting = match states.get(&step.id) {
                _ if moved.contains_key(&step.id) => None,
                // Waiting for its owner's approval, not on its peer.
                Some(StepState::WaitingForPeer { progress })
                    if progress.waiting == Some(Waiting::Signoff) =>
                {
                    None
                }
                // Following its folder's squad, it moves only from a peer that is away.
                Some(
                    StepState::WaitingForPeer { progress }
                    | StepState::Running {
                        progress: Some(progress),
                        ..
                    },
                ) if follows => super::away::peer_away(progress).then_some(progress),
                Some(StepState::WaitingForPeer { progress }) => Some(progress),
                Some(StepState::Running {
                    progress: Some(progress),
                    ..
                }) if matches!(progress.phase, Phase::Queued | Phase::PeerPaused) => Some(progress),
                _ => None,
            };
            let Some(progress) = waiting else {
                self.0.remove(&step.id);
                continue;
            };
            let since = *self.0.entry(step.id.clone()).or_insert(now);
            if now.duration_since(since) >= fallback.wait(minute) {
                self.0.remove(&step.id);
                let minutes = fallback.minutes();
                let said = crate::runs::one_line(&progress.text);
                let why = if follows {
                    super::away::moved_why(peer, minutes, &fallback.squad, &said)
                } else {
                    format!(
                        "it waited {minutes} minute{} on {peer}: {said}",
                        if minutes == 1 { "" } else { "s" },
                    )
                };
                due.push((step.id.clone(), Target::Squad(fallback.squad.clone()), why));
            }
        }
        due
    }

    /// Step `id` waited through its grace for its peer to come back upgraded (#4163), and now
    /// counts as one whose peer is away: since the peer went away, not since the grace ended.
    fn count_grace(&mut self, id: &str, aways: &mut UpgradeAways) {
        if let Some(left) = aways.left(id) {
            self.0.insert(id.to_owned(), left);
        }
    }

    fn any(&self) -> bool {
        !self.0.is_empty()
    }
}

/// A sign-off sent these steps back, or a review that changes nothing sent the work it
/// reviewed back to be fixed (`fix`, #2531). A worker only knows about its attempts within
/// this round, so this is reported separately from worker progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRound {
    pub signoff: String,
    pub steps: Vec<String>,
    pub note: String,
    pub round: u32,
    pub allowed: u32,
    /// What the boss's delegated judgment sent the sign-off back for so far, kept with the run
    /// (see [`SentWork::Approval`]).
    pub sent_back: Vec<String>,
    /// A review's checks failed on the work, not a sign-off's answer.
    pub fix: bool,
}

/// [`run_plan`] as part of `ctx`: each step's request says which run and step it is,
/// running steps report what their peer last said it is doing, squad steps go to the
/// member with the least work (counting other agents' tasks) and move to another
/// member when theirs refuses or drops them. When a member stops after starting,
/// another member can take over once with its kept work. `timeout=` cancels a step
/// (on every level below it too) that runs too long: only the time its task runs counts,
/// not the time it waits at its member before it starts (#1629), nor the time its checks run
/// after its model (#2004).
pub async fn run_plan_with(
    agent: &Agent,
    squads: &SquadStore,
    plan: &Plan,
    ctx: &RunContext,
    mut on_update: impl FnMut(&str, &StepState),
) -> BTreeMap<String, StepState> {
    run_plan_reporting(agent, squads, plan, ctx, true, |id, state, _| {
        on_update(id, state);
    })
    .await
}

/// Whether its peer refused a step's task for its hourly limit for this agent (#2205).
fn quota_refused(result: &Result<Delivered>) -> bool {
    result
        .as_ref()
        .is_ok_and(|delivered| delivered.refused && delivered.quota_refused)
}

/// Whether `peer` refused `step`, and placement keeps the step off it now for want of a
/// PowerShell 7 there (#4895, see [`no_shell`]).
fn shell_refused(agent: &Agent, step: &Step, peer: &str, result: &Result<Delivered>) -> bool {
    result.as_ref().is_ok_and(|delivered| delivered.refused)
        && agent
            .peers()
            .iter()
            .any(|info| info.name == peer && no_shell(step, info).is_some())
}

/// Whether the peer running a step in `state` is this agent or one of its owner's own: only
/// their development facts' word that a review round's threads were written by accounts the
/// owner trusts counts (#2462). Another person's peer judges them by whom it trusts.
fn reported_by_own(agent: &Agent, ctx: &RunContext, state: Option<&StepState>) -> bool {
    let Some(StepState::Running { peer, .. }) = state else {
        return false;
    };
    if peer == agent.name() {
        return true;
    }
    let recipients = fresh_recipients(agent, ctx);
    let trust = &recipients.trust;
    trust
        .get_by_name(peer)
        .is_some_and(|found| trust.owns(&recipients.own, &found.id))
}

/// How a step's task on `peer` ended, for the run's ledger (#2267): `taken` says whether its
/// owner (true) or the boss (false) took it back from its peer to move it, and `approve` whether
/// the step is a sign-off, which finishes once it is answered, whatever the answer.
fn ledger_end(
    agent: &Agent,
    peer: &str,
    result: &Result<Delivered>,
    taken: Option<bool>,
    approve: bool,
) -> (TaskEnd, Option<Reason>) {
    if result.is_err()
        && let Some(by_owner) = taken
    {
        let by = if by_owner {
            Reason::Owner
        } else {
            Reason::Boss
        };
        return (TaskEnd::Moved, Some(by));
    }
    match result {
        Err(error) if error.is::<StepStopped>() => (TaskEnd::Paused, Some(Reason::Paused)),
        Err(error) if error.is::<super::step_clock::TimedOut>() => {
            (TaskEnd::TimedOut, Some(Reason::Timeout))
        }
        Err(error) if error.is::<StepMoved>() => (TaskEnd::Moved, Some(Reason::Owner)),
        Err(error) if error.is::<PeerPaused>() => (TaskEnd::Refused, Some(Reason::PeerPaused)),
        Err(error) if error.is::<PeerGone>() => (TaskEnd::Lost, None),
        Err(_) => (TaskEnd::Error, None),
        Ok(delivered) if delivered.model_refused.is_some() => {
            (TaskEnd::Refused, Some(Reason::ModelRefused))
        }
        Ok(delivered) if delivered.refused => {
            let output = &delivered.output;
            let reason = if delivered.quota_refused {
                Reason::HourlyLimit
            } else if crate::agent::queue_full_in(output).is_some() {
                Reason::QueueFull
            } else if crate::agent::installing_upgrade(output) {
                Reason::Upgrading
            } else if PeerPaused::from_refusal(agent, peer, output).is_some() {
                Reason::PeerPaused
            } else {
                Reason::Other
            };
            (TaskEnd::Refused, Some(reason))
        }
        Ok(_) if approve => (TaskEnd::Finished, None),
        Ok(delivered) if delivered.stopped.is_some() => (TaskEnd::Stopped, None),
        Ok(delivered) if delivered.ok => (TaskEnd::Finished, None),
        Ok(_) => (TaskEnd::Failed, None),
    }
}

fn wait_for_peer(
    id: &str,
    states: &mut BTreeMap<String, StepState>,
    text: String,
    on_update: &mut impl FnMut(&str, &StepState, Option<&ReviewRound>),
) {
    show_wait(
        id,
        states,
        Progress::new(Phase::PeerPaused, text),
        on_update,
    );
}

/// Step `id` waits for the member that holds its branch to come back, its card saying so as
/// `text`, and what its owner can do meanwhile (`hint`). It goes on by itself then: unlike a
/// step whose peer is paused, it reads as waiting (#4013).
fn wait_for_holder(
    id: &str,
    states: &mut BTreeMap<String, StepState>,
    text: String,
    hint: Option<String>,
    on_update: &mut impl FnMut(&str, &StepState, Option<&ReviewRound>),
) {
    let progress = Progress {
        hint: hint.map(String::into_boxed_str),
        waiting: Some(Waiting::Holder),
        ..Progress::new(Phase::PeerPaused, text)
    };
    show_wait(id, states, progress, on_update);
}

/// Step `id`'s round waits on its peer, its card saying `note` of why it goes nowhere else, in
/// place of what it said of that before (#1670).
fn show_stay(
    id: &str,
    note: String,
    waits: &mut RoundWaits,
    states: &mut BTreeMap<String, StepState>,
    on_update: &mut impl FnMut(&str, &StepState, Option<&ReviewRound>),
) {
    let Some(before) = waits.stay(id, note.clone()) else {
        return;
    };
    if let Some(StepState::Running {
        progress: Some(progress),
        ..
    }) = states.get_mut(id)
    {
        progress.text = noted(&progress.text, before.as_deref(), &note);
        on_update(id, &states[id], None);
    }
}

/// Step `id` waits for the peer it is pinned to to upgrade, its card saying so as `text`
/// (#4163). It goes on by itself then, so it reads as waiting, not as paused.
fn wait_for_upgrade(
    id: &str,
    states: &mut BTreeMap<String, StepState>,
    text: String,
    on_update: &mut impl FnMut(&str, &StepState, Option<&ReviewRound>),
) {
    let progress = Progress {
        waiting: Some(Waiting::Upgrade),
        ..Progress::new(Phase::PeerPaused, text)
    };
    show_wait(id, states, progress, on_update);
}

/// The peer that step `step`, as its card `state` says, waits for to upgrade (#4163).
fn upgrading_peer<'a>(step: &'a Step, state: &StepState) -> Option<&'a str> {
    let waited = matches!(state, StepState::WaitingForPeer { progress }
        if progress.waiting == Some(Waiting::Upgrade));
    match &step.target {
        Target::Peer(name) if waited => Some(name),
        _ => None,
    }
}

/// Whether step `step`, which waited for its peer to upgrade, waits on now that the peer went
/// away to restart onto it (#4163), rather than go to its squad at once or count as away: the
/// `move-after=` of its own fallback, else the grace its peer has to come back
/// ([`UpgradeAways`]), still ends the wait.
fn restarts_for(agent: &Agent, step: &Step, state: &StepState) -> bool {
    upgrading_peer(step, state).is_some_and(|name| agent.restarts_for_upgrade(name))
}

fn show_wait(
    id: &str,
    states: &mut BTreeMap<String, StepState>,
    progress: Progress,
    on_update: &mut impl FnMut(&str, &StepState, Option<&ReviewRound>),
) {
    let waiting = StepState::WaitingForPeer { progress };
    if states[id] != waiting {
        on_update(id, &waiting, None);
        states.insert(id.to_owned(), waiting);
    }
}

/// The owner's request a running step last waited for a slot with, for a move whose peer may
/// not confirm it (#3962).
fn queued_request(state: &StepState) -> Option<crate::pulls::RoundRequest> {
    match state {
        StepState::Running {
            progress: Some(progress),
            ..
        } => progress.queued_request,
        _ => None,
    }
}

/// `pull`, which a step's round would take along to another member, with the changes its peer was
/// sent (`asked`) and no round `began` on there (#4476), and its owner's request it waits with,
/// as `state` says: placement then leaves out the members that would drop them.
fn with_untaken(
    mut pull: crate::resume::ContinuedPull,
    asked: Option<&crate::pulls::PullRequestAsk>,
    began: bool,
    state: &StepState,
) -> crate::resume::ContinuedPull {
    let sent = asked
        .and_then(|ask| ask.carried_round())
        .filter(|sent| !began && !sent.patch.is_empty());
    if let Some(sent) = sent {
        pull.request.round = Some(Box::new(crate::pulls::MovedRound {
            pending: queued_request(state),
            unmatched: false,
            ..sent.clone()
        }));
    }
    pull
}

/// What a step's card says once it is sent to `peer`: `text` (why it went there), and for a
/// squad step whose model hasn't started there (`unstarted`, #1286), that it waits for it,
/// not that it runs.
fn sent_progress(text: Option<String>, peer: &str, unstarted: bool) -> Option<Progress> {
    match text {
        Some(text) if unstarted => Some(Progress::new(Phase::Queued, text)),
        Some(text) => Some(Progress::new(Phase::Running, text)),
        None if unstarted => Some(Progress::new(Phase::Queued, unstarted_text(peer))),
        None => None,
    }
}

/// What a squad step's card says once sent to `peer` while its model hasn't started there,
/// when the boss has nothing more to say of why it went there (#1286).
pub(crate) fn unstarted_text(peer: &str) -> String {
    format!("sent to {peer}: waiting for it to start")
}

/// A squad step waits here for a member's folder to free up (#1286): queued, not running,
/// its card saying for what.
fn wait_for_folder(
    id: &str,
    states: &mut BTreeMap<String, StepState>,
    text: String,
    on_update: &mut impl FnMut(&str, &StepState, Option<&ReviewRound>),
) {
    let waiting = StepState::WaitingForPeer {
        progress: folder_wait_progress(text),
    };
    if states[id] != waiting {
        on_update(id, &waiting, None);
        states.insert(id.to_owned(), waiting);
    }
}

/// A step waits here for its owner's approval to share their knowledge with its peer beyond
/// its scope (#1551): queued, for a sign-off, its card saying for what.
fn wait_for_approval(
    id: &str,
    states: &mut BTreeMap<String, StepState>,
    text: String,
    on_update: &mut impl FnMut(&str, &StepState, Option<&ReviewRound>),
) {
    let waiting = StepState::WaitingForPeer {
        progress: Progress {
            waiting: Some(Waiting::Signoff),
            ..Progress::new(Phase::Queued, text)
        },
    };
    if states[id] != waiting {
        on_update(id, &waiting, None);
        states.insert(id.to_owned(), waiting);
    }
}

/// What a step waiting for a free folder says (#1286): queued for a folder.
pub(super) fn folder_wait_progress(text: String) -> Progress {
    Progress {
        waiting: Some(Waiting::Folder),
        ..Progress::new(Phase::Queued, text)
    }
}

/// A squad step that checks another step's work waits here for a member other than the one
/// that did that work (#1671): queued, as for a free folder, its card saying for what.
fn wait_for_independent(
    id: &str,
    states: &mut BTreeMap<String, StepState>,
    text: String,
    on_update: &mut impl FnMut(&str, &StepState, Option<&ReviewRound>),
) {
    let waiting = StepState::WaitingForPeer {
        progress: independent_wait_progress(text),
    };
    if states[id] != waiting {
        on_update(id, &waiting, None);
        states.insert(id.to_owned(), waiting);
    }
}

/// What a check waiting for a member other than the one that did its work says (#1671):
/// queued, for something other than a slot or a folder.
pub(super) fn independent_wait_progress(text: String) -> Progress {
    Progress {
        waiting: Some(Waiting::Other),
        ..Progress::new(Phase::Queued, text)
    }
}

/// A step that could go to a member waits here for its turn in the boss's line (#1839): a step
/// ahead of it in line takes that member first. Queued, its card saying its place in line.
fn wait_for_turn(
    id: &str,
    states: &mut BTreeMap<String, StepState>,
    text: String,
    on_update: &mut impl FnMut(&str, &StepState, Option<&ReviewRound>),
) {
    let waiting = StepState::WaitingForPeer {
        progress: Progress {
            waiting: Some(Waiting::Other),
            ..Progress::new(Phase::Queued, text)
        },
    };
    if states[id] != waiting {
        on_update(id, &waiting, None);
        states.insert(id.to_owned(), waiting);
    }
}

async fn change_availability(
    agent: &Agent,
    step: &Step,
    action: AvailabilityStep,
    run: Option<String>,
    mut report: impl FnMut(Progress) + Send,
) -> Result<Delivered> {
    let Target::Peer(name) = &step.target else {
        bail!("an availability step needs a peer (@peer)");
    };
    let origin = run.map(|run| ControlOrigin {
        run,
        step: step.id.clone(),
    });
    let mut waiting = |steps_left| {
        let text = if steps_left == 0 {
            format!("waiting for {name} to become idle before it goes offline")
        } else {
            let noun = if steps_left == 1 { "step" } else { "steps" };
            format!("waiting for {name} to finish {steps_left} {noun} before it goes offline")
        };
        // No model or check runs for the step meanwhile: it waits for the peer's work.
        report(Progress {
            waiting: Some(Waiting::Peer),
            ..Progress::new(Phase::Running, text)
        });
    };
    let workers = agent
        .worker_supervisor()
        .filter(|workers| workers.worker(name).is_some());
    let result = if let Some(workers) = workers {
        workers
            .set_availability_with(name, action.state, action.now, origin, Some(&mut waiting))
            .await
    } else {
        agent
            .request_peer_control_with(name, action.state, action.now, origin, Some(&mut waiting))
            .await
    };
    let ok = matches!(result, Ok(ControlStatus::Applied));
    let output = match result {
        Ok(ControlStatus::Applied) if action.state == ControlState::Online => {
            format!("{name} is online again")
        }
        Ok(ControlStatus::Applied) if action.state == ControlState::Paused => {
            format!("{name} is paused")
        }
        Ok(status) => crate::agent::describe_control_status(name, action.state, &status),
        Err(error) => format!("{error:#}"),
    };
    let mut evidence = Evidence::new(
        crate::evidence::EvidenceKind::Availability,
        agent.name(),
        agent.id(),
        agent.id(),
        agent.new_task_id(),
    );
    let requested = step.availability_line().expect("availability step");
    evidence.prompt_sha256 = crate::evidence::sha256_hex(requested.as_bytes());
    Ok(Delivered {
        ok,
        evidence: Some(agent.sign_evidence(evidence, &output)),
        verified: true,
        output,
        ..Delivered::default()
    })
}

/// What a step's work gives when it ends: the step's id, its peer and its result, with the
/// section held from when the result came until the run has taken it in (#1800).
type StepEnd = (String, String, Result<Delivered>, RunSection);

/// `work`'s result, as it ends, and a section held from then until the run has taken it in:
/// a restart doesn't lose a result that came (#1800). `held`, the section the work holds while
/// it runs if it holds one, such as the boss's own Microsoft 365 changes, goes on as that
/// section; else one is taken at once, without waiting for a restart that waits.
async fn taken_in(
    agent: Agent,
    held: Option<RunSection>,
    work: impl Future<Output = Result<Delivered>>,
) -> (Result<Delivered>, RunSection) {
    let result = work.await;
    let section = match held {
        Some(held) => held,
        None => agent.take_in().await,
    };
    (result, section)
}

/// What ended a plan run's wait (see [`run_plan_reporting`]). The run waits in a future of its
/// own, on the heap, to keep the run's future small (#1532).
// Each one is handled as soon as it comes: boxing the large ones would only add allocations.
#[allow(clippy::large_enum_variant)]
enum Woke {
    /// The run was cancelled, or this agent stops its work.
    Stopped,
    /// A pause or a move changed, or it is time to look again.
    Changed,
    /// A step's work ended.
    Ended(Option<Result<StepEnd, tokio::task::JoinError>>),
    /// A merge attempt ended.
    Merged(Option<Result<merges::Attempt, tokio::task::JoinError>>),
    /// A peer's review job ended.
    Reviewed(Option<Result<peer_reviews::Job, tokio::task::JoinError>>),
    /// A peer's approval job ended.
    Approved(Option<Result<peer_approvals::Job, tokio::task::JoinError>>),
    /// A running step's peer said what it does.
    Progress(String, Progress),
}

impl Woke {
    /// Whether it is something that came to the run, which a restart would lose until the run
    /// takes it in (#1800): a step's result, a merge attempt or a peer's job that ended, or its
    /// stop. A pause, a move or a look its timers asked for is kept, or comes again.
    fn came(&self) -> bool {
        !matches!(self, Self::Changed | Self::Progress(..))
    }
}

/// The future `make` makes, made and kept on the heap. In a debug build, a future made in
/// [`run_plan_reporting`] itself takes its whole size in that function's stack frame, which is
/// on the stack whenever the run is polled (#1532).
pub(crate) fn on_heap<F: Future>(make: impl FnOnce() -> F) -> std::pin::Pin<Box<F>> {
    Box::pin(make())
}

/// Reports a change request with the updates to the sign-off and each step it needs
/// to see again. Callers using that information don't need the old progress lines.
///
/// A run kept for a restart (it has a journal, see [`RunContext::journal`]) holds this agent
/// busy only while it does something a restart would cut short (#1800): from the moment
/// something wakes it (a step's result, a sign-off, a merge attempt that ended, a pause or a
/// `wait:` that changed) until what it took in is saved and what that starts is done, such as
/// saving its record, sending a step or starting a merge. It holds none while it waits for
/// steps on peers, for CI, for sign-offs or on its timers, so a restart its owner asked for
/// goes ahead meanwhile, and the run goes on after it. A run that isn't kept would lose all of
/// it to a restart: it holds this agent busy from start to end.
pub(crate) async fn run_plan_reporting(
    agent: &Agent,
    squads: &SquadStore,
    plan: &Plan,
    ctx: &RunContext,
    legacy_review_progress: bool,
    mut on_update: impl FnMut(&str, &StepState, Option<&ReviewRound>),
) -> BTreeMap<String, StepState> {
    // The run's ledger takes in every state its steps go through (#2267).
    let ledger = ctx.ledger.clone();
    // What the run does is noted as it goes: an ask to try a step again now that it takes late
    // says what held it (#4431).
    let retries = &ctx.retries;
    let mut on_update = move |id: &str, state: &StepState, review: Option<&ReviewRound>| {
        let before = retries.doing("saving the run", None);
        ledger.state(id, state);
        on_update(id, state, review);
        retries.goes_on_with(before);
    };
    let sections = ctx.journal.is_some();
    // A run a restart would lose holds this agent busy from start to end, as a plan run.
    let mut section = Some(if sections {
        Box::pin(agent.run_section()).await
    } else {
        Box::pin(agent.whole_run()).await
    });
    let mut interruption = agent.work_interruption();
    // A caller can run a parsed plan without prepare(); routing and dispatch both need
    // its defaults. A prepared plan already has them and needs no copy.
    let resolved = plan
        .steps
        .iter()
        .any(|s| {
            s.runs_model()
                && ((plan.model.is_some() && s.model.is_none())
                    || (plan.effort.is_some() && s.effort.is_none())
                    || (plan.context_window.is_some() && s.context_window.is_none()))
        })
        .then(|| {
            let mut resolved = plan.clone();
            for step in &mut resolved.steps {
                plan.apply_model_defaults(step);
            }
            // On the heap, like the run's state below.
            Box::new(resolved)
        });
    let plan = resolved.as_deref().unwrap_or(plan);
    // The factory releases its pinned steps run as (#3048), as the run starts: each is checked
    // again before its step is sent, and never swapped for another.
    let skills = (ctx.owner_profile.as_ref().map(|p| p.skills()))
        .or_else(|| ctx.skills.clone())
        .map(Box::new);
    let planned_releases: HashMap<String, releases::AgentRelease> = match skills.as_deref() {
        Some(skills) => (plan.steps.iter())
            .filter_map(|s| Some((s.id.clone(), releases::resolve(skills, s).ok()??)))
            .collect(),
        None => HashMap::new(),
    };
    let mut sent_releases: HashMap<String, releases::AgentRelease> = HashMap::new();
    // Its owner's squads as saved when each step is placed, not as they were when it started
    // (#1943): a member added since takes its next steps, and one removed takes none.
    let live = Arc::new(LiveSquads::new(
        squads,
        ctx.owner_profile
            .as_ref()
            .map(crate::profile::Profile::squads_path),
    ));
    // A step moved elsewhere (#1050) takes its pull request steps with it.
    let moved_away = |step: &Step| {
        plan.steps
            .iter()
            .any(|s| s.id == step.id && s.target != step.target)
    };
    let pick_for_step = |step: &Step,
                         states: &BTreeMap<String, StepState>,
                         route: Option<&StepRoute>,
                         history: &CheckHistory| {
        // The heavy steps running, for the placement forecast (issue #1113).
        let heavy = if step.checks.is_empty() {
            Vec::new()
        } else {
            let peers = agent.peers();
            let machine_of = |name: &str| {
                let peer = peers.iter().find(|peer| peer.name == name)?;
                peer.machine.as_ref().map(|machine| machine.id.clone())
            };
            running_heavy(
                &plan.steps,
                states,
                history,
                merge_queue::now_ms(),
                machine_of,
            )
        };
        // A moved pull request step takes its open pull request over (#1309), as a resumed
        // run's does.
        let pull = route
            .and_then(|route| route.pull.as_ref())
            .or_else(|| ctx.resume.pulls.get(&step.id));
        // A step that carries images goes only to a peer whose model takes them (#1401).
        let images = step.runs_model() && ctx.images.carries(&step.id);
        // Made again from its kept work (#2176), a step goes only to a member that can take its
        // pull request step and commits that work without its model.
        let remaking = route.is_some_and(|route| route.remake);
        // What it would be sent holds Microsoft 365 content (#2311): only a managed machine
        // gets it, as the work it continues from goes with its labels. So do the results of a
        // step in a work repository's folder. A step for the owner's own peer (`pin=own`) may
        // hold such content in its task (#3053), and one after it gets that task and results.
        let kept_labels = route
            .and_then(|route| route.kept.as_ref())
            .map(|kept| kept.labels.clone())
            .unwrap_or_default();
        let recipients = fresh_recipients(agent, ctx);
        let squads = live.now();
        let own = super::own_peer::kept(plan, step);
        let peers = agent.peers();
        let in_words = super::managed::issue_in_words(plan, &peers, &squads, &recipients);
        let carries = super::managed::Carries {
            own,
            m365: own || sent_labels(ctx, plan, states, step, &kept_labels).is_some(),
            work: super::managed::work_given(plan, step, &peers, &recipients, |id| {
                super::managed::work_issue(&ctx.issue_texts.get(id), &recipients)
                    .or_else(|| in_words.clone())
            }),
        };
        let pr_routes = PullRequestRoutes::new(plan, &squads);
        pick_peer(
            agent,
            &with_round_provider(plan, pull, step, states),
            &squads,
            ctx,
            route,
            checked_work_maker(plan, step, states),
            history,
            &heavy,
            branch_holder(&pr_routes, pull, step, states),
            pr_branch(plan, pull, step, states),
            true,
            true,
            &carries,
            |peer| {
                let refusal = if let Some(pull) = pull {
                    pull.drops_changes(peer).or_else(|| {
                        (!pull.accepts_peer(step, peer)).then(|| {
                            format!(
                                "{} no longer shares a folder that can take over this pull request",
                                peer.name
                            )
                        })
                    })
                } else if moved_away(step) && !remaking {
                    None
                } else {
                    pr_routes.refusal(step, peer, Some(states))
                };
                refusal
                    .or_else(|| remaking.then(|| remakes::refusal(step, peer)).flatten())
                    .or_else(|| {
                        images
                            .then(|| {
                                agent
                                    .takes_images(peer.id, step.provider, step.model.as_deref())
                                    .err()
                            })
                            .flatten()
                            .map(|e| format!("{e:#}"))
                    })
            },
        )
        .map_err(|error| {
            let waits =
                pause_wait(&error).is_some() || waits_for_member(&error) || error.is::<PeerGone>();
            match pull.and_then(|pull| changes_wait(pull, step, &peers, &squads)) {
                Some(wait) if !waits => wait.into(),
                _ => error,
            }
        })
    };
    // Where each step pinned to a peer goes when its peer stays away (#1943): its folder's
    // squad in this plan, else in its plan conventions, else #any.
    let away: Box<HashMap<String, Fallback>> = {
        let linked = ctx
            .owner_profile
            .as_ref()
            .filter(|_| plan.steps.iter().any(super::away::follows_squad))
            .map(|profile| Linked::of_plan(profile, plan));
        let peers = agent.peers();
        let squads = live.now();
        Box::new(super::away::fallbacks(plan, |step| {
            let squad = linked.as_ref()?.squad_of(step, &peers, &squads)?;
            Some(squad.to_owned())
        }))
    };
    // A step follows that squad only while its peer is on its owner's allowlist, as the plan
    // check has it: one pinned to a name not on it, mistyped or removed, never goes elsewhere
    // unasked. It fails at once or, its peer removed, waits for its owner, as before (#1309).
    let on_allowlist = |step: &Step| match &step.target {
        Target::Peer(name) => agent.trusted().get_by_name(name).is_some(),
        _ => false,
    };
    // How a step moved from its peer that stays away (#1943) is placed in squad `to`: never on
    // the peer that did the work it checks. None while no member of `to` can run it: it stays
    // with its peer.
    let away_route =
        |step: &Step, to: &Target, states: &BTreeMap<String, StepState>, history: &CheckHistory| {
            let moved = Step {
                target: to.clone(),
                ..step.clone()
            };
            let mut route = StepRoute::default();
            if let Some(maker) = checked_work_maker(plan, step, states) {
                route.tried.insert(maker.to_owned());
            }
            match pick_for_step(&moved, states, Some(&route), history) {
                Ok(_) => Some(route),
                Err(error) if waits_for_member(&error) => Some(route),
                Err(_) => None,
            }
        };
    // The run's state lives on the heap from here on, to keep the run's future small: polling
    // a large one overflowed a test thread's stack in a debug build (#1532).
    // A resumed run's finished steps stay as they ended.
    let mut states: Box<BTreeMap<String, StepState>> = Box::new(
        plan.steps
            .iter()
            .map(|s| {
                let before = ctx.resume.finished.get(&s.id).filter(|st| st.finished());
                (s.id.clone(), before.cloned().unwrap_or(StepState::Waiting))
            })
            .collect(),
    );
    // From here, the run's ledger keeps where each step's time goes (#2267).
    ctx.ledger.begin(plan, &ctx.pauses);
    for step in &plan.steps {
        on_update(&step.id, &states[&step.id], None);
    }
    // What the boss's evidence runs say about squad members' checks (see [`choose_peer`]),
    // and, for `checks: auto`, how long the checks a pull request's CI also runs take there
    // and on the workers: read once here, and again when a step ends. A step's progress line
    // says how long its check usually takes its member, for any step with checks (#1109). A
    // pull request step's CI checks take their limits from it (#1623).
    let checks_mode = |folder: Option<&str>| plan_checks(plan, ctx, folder);
    let learns = plan.steps.iter().any(|s| !s.checks.is_empty() || s.pr);
    let history_dir = ctx.recipients.runs_dir.as_deref().filter(|_| learns);
    let mut history = Box::new(
        history_dir
            .map(|dir| CheckHistory::load(dir, crate::runs::unix_now()))
            .unwrap_or_default(),
    );
    if learns {
        history.with_run(&plan.steps, &states);
    }
    // The work it was waiting for before the restart, waited for again (once).
    let mut sent_before = Box::new(ctx.resume.sent.clone());
    // What became of that work at its peers (#1991).
    let mut restarts: Box<Restarts> = Box::default();
    let mut merges = Box::<merges::Merges>::default();
    // Peers that review pull requests for this agent review the plan's (#1127).
    let mut peer_reviewing = Box::new(peer_reviews::PeerReviews::of(&ctx.resume));
    // Peers that approve pull requests for this agent approve the plan's (#1128).
    let mut peer_approving = Box::<peer_approvals::PeerApprovals>::default();
    // What its pull requests wait for someone else's approval for, for messages to code owners.
    let mut approval_news = Box::<ApprovalNews>::default();
    // Which of the plan's sign-offs are approved, for the pull requests the boss watches
    // without their peers: each waits for those that hold its merge (#1510).
    let (approvals, approved) = tokio::sync::watch::channel(BTreeSet::new());
    // Its finished steps, for the settings that keep its sign-offs with their owner (#4620).
    let finished = crate::signoff::FinishedSteps::default();
    let mut running: JoinSet<StepEnd> = JoinSet::new();
    // Closing the pull requests the plan supersedes, once a pull request of its merged (#2529).
    let mut closing: JoinSet<()> = JoinSet::new();
    let (progress_tx, mut progress_rx) =
        tokio::sync::mpsc::unbounded_channel::<(String, Progress)>();
    let mut routes: Box<HashMap<String, StepRoute>> = Box::default();
    // Squad steps sent to a member, while they may wait there for its machine.
    let mut machine_waits: Box<HashMap<String, MachineWait>> = Box::default();
    // Pull request steps whose round waits on their peer (#1670).
    let mut round_waits = Box::new(RoundWaits::new(plan));
    // Pull request steps whose peer waited past the round drain time to upgrade (#2898).
    let mut round_drains: Box<RoundDrains> = Box::default();
    // The timeout clock of each step's work (#1629): its card says how much of its timeout it
    // has used.
    let mut clocks: Box<HashMap<String, StepClock>> = Box::default();
    let mut kept_clocks: Box<KeptClocks> = Box::default();
    // Steps its timeout cancelled while they merged their base branch in (#1943) or ran their
    // checks (#2004), run again once with more time.
    let mut timeout_resumes: Box<TimeoutResumes> = Box::default();
    // What each running step's attempt did as its member last said, and the id of the task
    // it went as: what its timeout cuts short is kept, so it can be tried again now (#2962).
    let mut made: Box<HashMap<String, CutWork>> = Box::default();
    let mut task_ids: Box<HashMap<String, u64>> = Box::default();
    // How to stop each running step to move it (#1309), and the open pull request each pull
    // request step follows, as its peer last said.
    let mut stops: Box<HashMap<String, tokio::sync::oneshot::Sender<Stop>>> = Box::default();
    let mut open_pulls: Box<HashMap<String, crate::pulls::retry::PullRef>> = Box::default();
    // What each running pull request step's task asks its peer for (#1519): the work it opens
    // its pull request from, or the open one it takes over. A move hands that work on with the
    // pull request, taken over where the step goes (`handing`, while its peer stops it), in the
    // repository its peer said the step's folder is linked to (`handovers`: as worked out while
    // that peer was connected, for a move once it has dropped).
    let mut pull_asks: Box<HashMap<String, crate::pulls::PullRequestAsk>> = Box::default();
    let mut handovers: Box<HashMap<String, crate::resume::ContinuedPull>> = Box::default();
    let mut handing: Box<HashMap<String, crate::resume::ContinuedPull>> = Box::default();
    // The repository each step this run sent works in, as its peer's folder was linked then, if
    // it was, until its state keeps it once it is done (#4643). A step taken up again after a
    // restart keeps the one it was sent with.
    let mut step_repos: Box<BTreeMap<String, Option<StepRepo>>> = Box::new(
        (ctx.resume.sent.iter())
            .map(|(id, sent)| (id.clone(), sent.repo.clone()))
            .collect(),
    );
    // Steps whose peer refused them while installing an upgrade, waiting for it (#1264).
    let mut upgrade_waits: Box<HashMap<String, UpgradeWait>> = Box::default();
    let mut upgrade_aways = Box::<UpgradeAways>::default();
    // Pull request steps waiting for the member that holds their branch, and the branches its
    // pull request steps are about to take: the boss asks the members holding them to upgrade
    // when idle only once they are taken (#2111).
    let mut holder_waits = Box::new(HolderWaits::new(agent.branch_holds(ctx.plan)));
    // What a running step's card and result say about where it runs (see [`Choice`]).
    let mut notes: Box<HashMap<String, String>> = Box::default();
    // What a pull request step's peer runs too old a release to do, kept apart from why the
    // step was sent there: it still holds once the peer follows the pull request.
    let mut skips: Box<HashMap<String, Vec<String>>> = Box::default();
    // What the work each step this run sent started from was made on (#2309), until its state
    // keeps it once it is done (#2480): a fan-in merges only work made on the versions there.
    // A restarted or resumed run's steps keep what they had (see [`fan_in::kept`]).
    let mut built_on: Box<HashMap<String, fan_in::BuiltOn>> = Box::new(fan_in::kept(&ctx.resume));
    // Even an unsaved run of a parsed plan needs an id for the peer's audit trail.
    let control_run = ctx.run_id.clone().or_else(|| {
        plan.steps
            .iter()
            .any(|step| step.availability.is_some())
            .then(crate::runs::new_run_id)
    });
    let mut chain: Vec<String> = ctx.chain.iter().map(ToString::to_string).collect();
    chain.push(agent.id().to_string());
    let record_pull_request_checks = ctx.chain.is_empty() || ctx.record_pull_request_checks;
    // The rounds of changes each sign-off's approver asked for, the note of their last
    // one, and the steps to do again for them (see [`Step::changes`]).
    let mut rounds: Box<HashMap<String, u32>> = Box::default();
    let mut asked: Box<HashMap<String, String>> = Box::default();
    // What the boss's delegated judgment sent each sign-off back for, kept with the run (see
    // [`crate::signoff::Review::sent_back`]).
    let mut sent_back: Box<HashMap<String, Vec<String>>> = Box::default();
    let mut reworks: Box<HashMap<String, Rework>> = Box::new(
        ctx.resume
            .redo
            .iter()
            .filter(|(step, _)| !states.get(*step).is_some_and(StepState::finished))
            .map(|(step, rework)| (step.clone(), rework.clone()))
            .collect(),
    );
    // The request each sign-off was asked with: an apply step makes the Microsoft 365
    // changes only if your signed answer is for a request that showed exactly them (see
    // [`signed_changes`]).
    let mut asked_texts: Box<HashMap<String, String>> = Box::default();
    // `merge=hold` holds its step's merge once (#1125): released, it stays released.
    if let Some(profile) = &ctx.owner_profile {
        for step in plan.steps.iter().filter(|step| step.pr && step.merge_hold) {
            if !states.get(&step.id).is_some_and(StepState::finished)
                && ctx.pauses.hold_planned(&step.id, merges::PLANNED_HOLD)
            {
                merges::report_hold(agent, profile, ctx, &step.id, true, merges::PLANNED_HOLD);
            }
        }
    }
    // Its owner pausing or resuming it, or one of its steps, wakes it (#1035).
    let mut pause_changes = ctx.pauses.subscribe();
    // Where steps that hadn't started were moved, as this run applied it (#1050), and the
    // running steps taken back from their peer to move: where to, why, and whether their
    // owner moved them (#1309).
    let mut targets = Box::new(ctx.moves.now());
    let mut moving: Box<HashMap<String, (Target, String, bool)>> = Box::default();
    // Those of them its owner starts again on the peer they run on (#4360), each with how to say
    // that it moves to another peer after all.
    let mut starting_again: Box<HashMap<String, Option<tokio::sync::oneshot::Sender<()>>>> =
        Box::default();
    // Steps waiting at the boss because their peer is gone on purpose, with why (#1309).
    let mut peer_gone: Box<HashMap<String, String>> = Box::default();
    let mut pin_waits = Box::<PinWaits>::default();
    // Its steps that wait for room, in the boss's line: they take room in its order (#1839).
    // The members its steps' tasks wait at are told their new ranks.
    let mut line = Box::new(RunLine::new(ctx, agent));
    // The answers it got to share the owner's knowledge beyond its scope (#1551); dropped
    // with the run, it withdraws the approvals still asked.
    let mut shares = Box::new(Shares::new(agent, ctx));
    let minute = ctx.fallback_minute.unwrap_or(Duration::from_secs(60));
    let mut move_changes = ctx.moves.subscribe();
    // Its owner trying a failed step again now wakes it (#2962).
    let mut retry_changes = ctx.retries.subscribe();
    // A step tried again now before a restart goes on from its work where that is (#2962),
    // unless another member is given it as a patch (#4837).
    let retries = ctx.retries.now();
    for (id, retried) in retries.retried.clone() {
        if !states.get(&id).is_some_and(StepState::finished)
            && retried.work.progressed()
            && !retries.as_patch(&id)
            && let Some(original) = plan.steps.iter().find(|step| step.id == id)
        {
            retry_on_member(
                plan,
                original,
                &targets,
                &states,
                &mut routes,
                retried.work.peer,
            );
        }
    }
    'run: loop {
        note_finished(&finished, plan, &states);
        ctx.retries.doing("moving steps", None);
        // Its plan's pauses and waits may have changed what its waiting steps' time goes to.
        ctx.ledger.tick();
        // Its owner's squads as saved now (#1943): see [`LiveSquads`].
        let live_squads = live.now();
        let squads: &SquadStore = &live_squads;
        // A step whose peer didn't come back from its upgrade in time fails as a machine stop.
        let gone: Vec<String> = upgrade_waits
            .iter()
            .filter(|(id, wait)| {
                wait.over() && matches!(states.get(*id), Some(StepState::WaitingForPeer { .. }))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            let state = upgrade_waits.remove(&id).expect("waiting").gave_up();
            on_update(&id, &state, None);
            states.insert(id, state);
        }
        // Its owner moved running steps once their attempt, or a pull request step's round,
        // ends (#1600): one whose attempt or round ended moves below, as one moved now.
        move_after_attempts(&ctx.moves, plan, &mut states, |id, state| {
            on_update(id, state, None);
        });
        // Its owner moved steps (#1050): one waiting goes there now, one queued on its peer is
        // taken back first, and one running there is stopped first (#1309). One started again
        // where it runs stops there first too (#4360).
        let (moves, asked_again) = ctx.moves.take();
        for (id, to) in moves {
            // It goes to the peer its owner names, even one whose provider's sign-in failed when
            // it ran there (#4476): they may have signed in again.
            if let Target::Peer(name) = &to
                && let Some(route) = routes.get_mut(&id)
            {
                route.signed_out.remove(name);
            }
            let asked_again = asked_again.contains(&id);
            let again = asked_again
                && matches!((states.get(&id), &to),
                    (Some(StepState::Running { peer, .. }), Target::Peer(name)) if peer == name);
            let restarting = starting_again.get_mut(&id);
            if !again && restarting.is_none() && targets.get(&id) == Some(&to) {
                if asked_again {
                    // It ended or stopped before this run could start it again.
                    ctx.moves.take_ask(&id);
                }
                continue;
            }
            if let Some((going, _, _)) = moving.get_mut(&id) {
                // Its peer may be away: it no longer waits for it to stop (#4360).
                if *going != to
                    && let Some(elsewhere) = restarting.and_then(Option::take)
                {
                    let _ = elsewhere.send(());
                }
                *going = to;
                continue;
            }
            // Its owner says where it goes now, not its gone peer (#1309).
            peer_gone.remove(&id);
            let ask = ctx.moves.take_ask(&id).unwrap_or_else(|| MoveAsk {
                by: "you".to_owned(),
                why: None,
            });
            match states.get(&id) {
                Some(StepState::Running { peer, .. }) => {
                    let why = ask.said_for(peer);
                    // A pull request step moves with the open pull request it follows, taken
                    // over where it goes (#1309); where it can't be, the step keeps running
                    // where it is (#1519).
                    let original = plan.steps.iter().find(|step| step.id == id);
                    let handover = original.filter(|step| step.pr).map(|step| {
                        let before = routes
                            .get(&id)
                            .and_then(|route| route.pull.as_ref())
                            .or_else(|| ctx.resume.pulls.get(&id))
                            .or_else(|| handovers.get(&id));
                        moved_takeover(
                            agent,
                            plan,
                            step,
                            &states,
                            squads,
                            peer,
                            Some(&to),
                            open_pulls.get(&id),
                            pull_asks.get(&id),
                            before,
                            &why,
                        )
                    });
                    if let Some(Err(_)) = &handover {
                        let here = targets
                            .get(&id)
                            .cloned()
                            .or_else(|| original.map(|step| step.target.clone()));
                        if let Some(here) = here {
                            ctx.moves.move_step(&id, here.clone());
                            targets.insert(id, here);
                        }
                        continue;
                    }
                    let taken = !again
                        && machine_waits
                            .get_mut(&id)
                            .is_some_and(|wait| wait.take_back(why.clone()));
                    let (elsewhere, moves_on) = tokio::sync::oneshot::channel();
                    let stop = Stop {
                        why: why.clone(),
                        pull: original.is_some_and(|step| step.pr),
                        again: again.then_some(moves_on),
                    };
                    // Only its peer's answer ends the wait to start again (#4360).
                    let clock = clocks.get(&id).filter(|_| again);
                    if let Some(clock) = clock {
                        clock.starts_again(true);
                    }
                    let stopped =
                        !taken && stops.remove(&id).is_some_and(|to| to.send(stop).is_ok());
                    if let Some(clock) = clock {
                        clock.starts_again(stopped);
                    }
                    if stopped && again {
                        starting_again.insert(id.clone(), Some(elsewhere));
                    }
                    if taken || stopped {
                        if let Some(Ok(takeover)) = handover {
                            handing.insert(id.clone(), takeover);
                            routes.entry(id.clone()).or_default().queued_request =
                                queued_request(&states[&id]);
                        }
                        moving.insert(id, (to, why, true));
                    } else {
                        targets.insert(id, to);
                    }
                }
                Some(StepState::Waiting | StepState::WaitingForPeer { .. }) => {
                    // Its card and its result say who moved it from where it was to go, and
                    // why (#1309).
                    let from = targets.get(&id).or_else(|| {
                        plan.steps
                            .iter()
                            .find(|step| step.id == id)
                            .map(|step| &step.target)
                    });
                    let from = match from {
                        Some(Target::Peer(name)) => name.clone(),
                        Some(target) => target.to_string(),
                        None => String::new(),
                    };
                    routes.entry(id.clone()).or_default().moved_by =
                        Some(format!("moved {}", ask.said_for(&from)));
                    upgrade_waits.remove(&id);
                    holder_waits.end(&id);
                    targets.insert(id.clone(), to);
                    if !matches!(states[&id], StepState::Waiting) {
                        on_update(&id, &StepState::Waiting, None);
                        states.insert(id, StepState::Waiting);
                    }
                }
                _ => {
                    targets.insert(id, to);
                }
            }
        }
        // Its owner tried failed steps again now (#2962): each that is eligible then waits
        // again, with the steps skipped behind it, and goes on from its work with twice the
        // time its last attempt had. Each ask is answered once that is kept, or with why not.
        for (id, answer) in ctx.retries.take_asks() {
            let retries = ctx.retries.now();
            let retried = match retry_now::retry(plan, &mut states, &retries, &id) {
                Ok(retried) => retried,
                Err(why) => {
                    let _ = answer.send(Err(why));
                    continue;
                }
            };
            if let Some(original) = plan.steps.iter().find(|step| step.id == id) {
                let peer = retried.work.peer.clone();
                retry_on_member(plan, original, &targets, &states, &mut routes, peer);
            }
            let again: Vec<String> = std::iter::once(id.clone())
                .chain(retried.taken_back.iter().cloned())
                .collect();
            ctx.retries.retried(&id, retried.clone());
            for step in again {
                on_update(&step, &StepState::Waiting, None);
            }
            let _ = answer.send(Ok(retried));
        }
        // Skip steps whose prerequisites failed; start steps whose prerequisites are done.
        let mut changed = true;
        while changed {
            changed = false;
            for original in &plan.steps {
                if ctx.cancellation.requested() || interruption.stopped() || agent.standby() {
                    break 'run;
                }
                // A step made again from its kept work that ended before its task was sent (no
                // member could take it, or it was refused there) ends as it did before, and its
                // pull request step fails saying why (#2176).
                for id in holder_waits.remakes.settled(&states) {
                    let (state, failed) = holder_waits.remakes.ended(&id, states[&id].clone());
                    targets.remove(&id);
                    if let Some((pr, failed)) = failed {
                        on_update(&pr, &failed, None);
                        states.insert(pr, failed);
                    }
                    on_update(&id, &state, None);
                    states.insert(id, state);
                }
                if !matches!(
                    states[&original.id],
                    StepState::Waiting | StepState::WaitingForPeer { .. }
                ) {
                    continue;
                }
                ctx.retries.doing("starting", Some(&original.id));
                // On the heap, as its pull request and peer below: each is kept while the
                // step's Work IQ search runs.
                let mut routed_step = Box::new(routed(plan, original, &targets, &states));
                // Run again with more time after its timeout cancelled it merging (#1943) or
                // running its checks (#2004).
                if let Some(secs) = timeout_resumes.timeout(&original.id) {
                    routed_step.to_mut().timeout = Some(secs);
                }
                // Tried again now with twice the time its last attempt had (#2962), or more if it
                // ran again with more since.
                if let Some(retried) = ctx.retries.of(&original.id) {
                    let more = timeout_resumes.timeout(&original.id).unwrap_or(0);
                    routed_step.to_mut().timeout = Some(retried.timeout.max(more));
                }
                let step = &**routed_step;
                if let Some(dep) = step.after.iter().find(|d| {
                    matches!(
                        states[*d],
                        StepState::Failed { .. }
                            | StepState::Skipped { .. }
                            | StepState::Cancelled { .. }
                    )
                }) {
                    let state = StepState::Skipped {
                        reason: format!("step {dep} did not succeed"),
                    };
                    on_update(&step.id, &state, None);
                    states.insert(step.id.clone(), state);
                    changed = true;
                    continue;
                }
                if !step
                    .after
                    .iter()
                    .all(|d| matches!(states[d], StepState::Done { .. }))
                {
                    continue;
                }
                // A held step, or one that hasn't started in a paused plan, waits (#1035);
                // work sent before a restart is waited for again (its pauses still apply).
                if ctx.pauses.holds(&step.id) && !sent_before.contains_key(&step.id) {
                    holder_waits.end(&step.id);
                    if !matches!(states[&step.id], StepState::Waiting) {
                        on_update(&step.id, &StepState::Waiting, None);
                        states.insert(step.id.clone(), StepState::Waiting);
                    }
                    continue;
                }
                // The step that made its branch is made again from its kept work (#2176): it
                // waits for that, then opens its pull request from the new branch.
                if let Some(text) = holder_waits.remakes.waited_for(&step.id) {
                    wait_for_peer(&step.id, &mut states, text, &mut on_update);
                    continue;
                }
                let moved_pull = routes
                    .get(&step.id)
                    .and_then(|route| route.pull.clone())
                    .map(Box::new);
                let pull = moved_pull
                    .as_deref()
                    .or_else(|| ctx.resume.pulls.get(&step.id));
                if let Some(pull) = pull
                    && let Err(error) = pull.repository()
                {
                    if !pull.original_online(step, &agent.peers()) {
                        wait_for_peer(
                            &step.id,
                            &mut states,
                            pull.repository_wait(&error),
                            &mut on_update,
                        );
                        continue;
                    }
                    // A watch saved before we required a repository must go back to the signer.
                    if sent_before
                        .get(&step.id)
                        .is_some_and(|sent| matches!(sent.work, SentWork::PullWatch))
                    {
                        sent_before.remove(&step.id);
                    }
                }
                if let Some(pull) = pull.filter(|p| p.on_boss && p.repository().is_ok()) {
                    let id = step.id.clone();
                    let peer = "you".to_owned();
                    let sent = sent_before.remove(&id).unwrap_or_else(|| SentStep {
                        peer: peer.clone(),
                        peer_id: None,
                        task_id: agent.new_task_id(),
                        pr_note: None,
                        skipped: Vec::new(),
                        merge_attempts: BTreeMap::new(),
                        reviewed_declines: BTreeMap::new(),
                        built_on: None,
                        repo: None,
                        handed_on_by: peer_reviewing.handed_on_by(&id),
                        work: SentWork::PullWatch,
                    });
                    let watching = match &step.target {
                        // A step on a squad goes only to its members (#1309).
                        Target::Squad(squad) => format!(
                            "the boss is watching for merging only because {} was gone and no \
                             other member of #{squad} can take it over",
                            pull.request.from
                        ),
                        _ => format!(
                            "the boss is watching for merging only because {} was gone",
                            pull.request.from
                        ),
                    };
                    let state = StepState::Running {
                        peer: peer.clone(),
                        progress: Some(merges::watch_progress(
                            pull,
                            &watching,
                            crate::protocol::Waiting::Github,
                        )),
                    };
                    // No peer follows it to hand on to another (#1519).
                    ctx.moves.set_pull_refusal(
                        &id,
                        Some(format!(
                            "the boss is watching pull request #{} for merging only: stop the \
                             run and resume it on a peer that can take it over",
                            pull.request.pull.number
                        )),
                    );
                    on_update(&id, &state, None);
                    states.insert(id.clone(), state);
                    ctx.retro.started(&id, &peer);
                    ctx.ledger.placed_to_go_on(&id, &peer, Some(sent.task_id));
                    task_ids.insert(id.clone(), sent.task_id);
                    let report = ctx.retro.clone().reporting(id.clone(), progress_tx.clone());
                    let report = ctx.ledger.watching(&id, report);
                    // The boss follows it itself: its timeout counts from now (#1629), but for
                    // the time it is ready with its merge held (#2607).
                    let clock = StepClock::running(step.timeout);
                    let report = clock.clone().reporting(report);
                    let agent = agent.clone();
                    let ctx = ctx.clone();
                    let step = step.clone();
                    let pull = pull.clone();
                    let approved = approved.clone();
                    let record_checks = (record_pull_request_checks && plan.claims.is_empty())
                        || sources_rely_on_ci(plan, original, &states);
                    merges::send_approved(&approvals, plan, &states);
                    let plan = plan.clone();
                    clocks.insert(id.clone(), clock.clone());
                    running.spawn(on_heap(move || async move {
                        let pauses = ctx.pauses.clone();
                        let work = merges::watch_without_peer(
                            &agent,
                            &ctx,
                            &plan,
                            &step,
                            &pull,
                            sent,
                            approved,
                            record_checks,
                            report,
                        );
                        let work = within_pauses(clock, pauses, id.clone(), false, work);
                        let (result, section) = taken_in(agent.clone(), None, work).await;
                        (id, peer, result, section)
                    }));
                    continue;
                }
                if let Some(mut sent) = sent_before.remove(&step.id) {
                    merges.watch(ctx, step, &sent);
                    let maker = checked_work_maker(plan, step, &states);
                    let pr_note = sent.pr_note.take();
                    skips.insert(step.id.clone(), std::mem::take(&mut sent.skipped));
                    let (mut approval_steps, mut review) = (None, None);
                    if let SentWork::Approval {
                        text,
                        changes,
                        round,
                        superseded,
                        sent_back: sent_back_for,
                        ..
                    } = &mut sent.work
                    {
                        asked_texts.insert(step.id.clone(), text.clone());
                        rounds.insert(step.id.clone(), *round);
                        sent_back.insert(step.id.clone(), sent_back_for.clone());
                        *changes &= *round < step.changes.unwrap_or(DEFAULT_CHANGE_ROUNDS);
                        if sent.peer_id.is_none() {
                            let earlier = ancestors(plan, &step.id);
                            approval_steps = Some(signoff_steps(plan, &earlier, &states));
                            review = delegated_review(
                                plan,
                                step,
                                &earlier,
                                ctx,
                                sent_back_for,
                                &finished,
                            );
                            if let Some(review) = &mut review {
                                review.interrupted = *superseded;
                            }
                        }
                    }
                    let resumed = "taken up again after this agent restarted";
                    let mut text = if let SentWork::Task {
                        handoff: Some(handoff),
                        ..
                    } = &sent.work
                    {
                        let route = routes.entry(step.id.clone()).or_default();
                        route.tried.insert(handoff.peer.clone());
                        route.handoff = Some(handoff.clone());
                        format!("{}; {resumed}", handoff.note())
                    } else {
                        resumed.to_owned()
                    };
                    // What its task asks its peer for, as kept: a move hands it on (#1519).
                    let pull_ask = match &sent.work {
                        SentWork::Task { task, .. } => task.pull_request.as_deref().cloned(),
                        _ => None,
                    };
                    // A task's timeout goes on from where it was before the restart (#4360).
                    let clock = clock_again(ctx, &step.id, &sent, step.timeout);
                    // Moved, a pull request step's peer hands on a round in progress (#1600).
                    let (hand_over, handing_over) = hand_over_channel(step);
                    // Its task's request goes again without a rank: its member hears the one it
                    // waits at now (#1839).
                    let rejoined =
                        matches!(sent.work, SentWork::Task { .. }).then_some(sent.task_id);
                    let at_peer = rejoined.is_some() && sent.peer_id.is_some();
                    // One for the owner's own peers goes there again only while it is one (#3053).
                    let resend = sent
                        .peer_id
                        .as_deref()
                        .and_then(|id| id.parse().ok())
                        .and_then(|id| {
                            super::own_peer::send_check(plan, step, &sent.peer, id, ctx, &live)
                        });
                    // The ledger goes on with the same work as it was (#2267).
                    let sent_task = sent.task_id;
                    // Its timeout still tells what it made from what it started from (#4837).
                    let started = match &sent.work {
                        SentWork::Task { task, .. } => Started::of(task),
                        _ => Started::default(),
                    };
                    let (peer_name, work) = rejoin(
                        agent,
                        sent,
                        resend,
                        &progress_tx,
                        &ctx.retro,
                        &ctx.ledger,
                        &ctx.retries,
                        &step.id,
                        approval_steps,
                        review,
                        handing_over.map(|stop| (step.pr.then_some(&ctx.pauses), stop)),
                        &clock,
                        (!step.pr).then_some(&ctx.pauses),
                    );
                    if let Some(task_id) = rejoined {
                        line.sent(&step.id, task_id, Rank::default());
                    }
                    if at_peer {
                        restarts.rejoined(ctx, &step.id, &peer_name);
                    }
                    if let Some(ask) = pull_ask {
                        let handover = moved_takeover(
                            agent,
                            plan,
                            step,
                            &states,
                            squads,
                            &peer_name,
                            None,
                            open_pulls.get(&step.id),
                            Some(&ask),
                            pull,
                            "",
                        );
                        keep_handover(&ctx.moves, &mut handovers, &step.id, handover);
                        pull_asks.insert(step.id.clone(), ask);
                    }
                    if let Some(note) = pr_note {
                        text.push_str("; ");
                        text.push_str(&note);
                        notes.insert(step.id.clone(), note);
                    } else if matches!(step.target, Target::Squad(_))
                        && maker == Some(peer_name.as_str())
                    {
                        notes.insert(step.id.clone(), same_peer_note(&peer_name));
                    }
                    let state = StepState::Running {
                        peer: peer_name.clone(),
                        progress: Some(Progress::new(Phase::Running, text)),
                    };
                    on_update(&step.id, &state, None);
                    states.insert(step.id.clone(), state);
                    let id = step.id.clone();
                    ctx.retro.started(&id, &peer_name);
                    ctx.retro.resumed(&id);
                    ctx.ledger.placed(&id, &peer_name, Some(sent_task));
                    task_ids.insert(id.clone(), sent_task);
                    let work: Work = if stops_to_move(step) {
                        let (stop, stopped) = tokio::sync::oneshot::channel();
                        stops.insert(id.clone(), stop);
                        Box::pin(unless_stopped(work, stopped, hand_over))
                    } else {
                        work
                    };
                    clocks.insert(id.clone(), clock.clone());
                    let taking = Taking::of(agent, ctx, step, rejoined, started);
                    let work = within_pauses(clock, ctx.pauses.clone(), id.clone(), !step.pr, work);
                    let work = taking_left(taking, work);
                    let agent = agent.clone();
                    running.spawn(async move {
                        let (result, section) = taken_in(agent, None, work).await;
                        (id, peer_name, result, section)
                    });
                    continue;
                }
                let deps: Vec<Earlier> = step
                    .after
                    .iter()
                    .filter_map(|d| match &states[d] {
                        StepState::Done { peer, output, .. } => Some(Earlier {
                            id: d.as_str(),
                            peer: peer.as_str(),
                            task: plan
                                .steps
                                .iter()
                                .find(|s| &s.id == d)
                                .map(Step::own_text)
                                .unwrap_or_default(),
                            output: output.as_str(),
                            applied: fan_in::holds(&states, step, d),
                        }),
                        _ => None,
                    })
                    .collect();
                // The issues it works on and names, as their tracker has them (people wrote
                // them).
                let mut issue = issue_section(step, &ctx.issue_texts.get(&step.id));
                // A later step makes the Microsoft 365 changes it proposes: it says how.
                if plan
                    .steps
                    .iter()
                    .any(|s| s.applies_changes() == Some(step.id.as_str()))
                {
                    issue += &changes::instruction();
                }
                let fail = |error: String| StepState::failed(None, error);
                // What its card says while it is done again for a sign-off's changes.
                let mut again: Option<String> = None;
                // Whether it goes on from what its placement before this one left (#4402).
                let mut goes_on = false;
                // Where it runs, when that needs saying (see [`Choice`]).
                let mut note: Option<String> = None;
                // What its peer's release can't do of what it asks (see `skips`).
                let mut skipped: Vec<String> = Vec::new();
                // Why it went to the squad member it did, when that needs saying.
                let mut reason: Option<String> = None;
                // Its timeout's clock (#1629): work the boss does itself counts from its start;
                // a task sent to a member, from when the member says it runs there.
                let mut clock = StepClock::running(step.timeout);
                // The section the boss's own work holds while it runs, which a restart would
                // cut short, until the run takes its result in (#1800).
                let mut holds: Option<RunSection> = None;
                // The id of its task or sign-off, for the run's ledger (#2267).
                let mut sent_task: Option<u64> = None;
                // The earlier work that task starts from (#4837).
                let mut started = Started::default();
                let (peer_name, work): (
                    String,
                    std::pin::Pin<Box<dyn Future<Output = Result<Delivered>> + Send>>,
                ) = if step.approve {
                    // An approver sees what the steps before it created (directly or
                    // through other approvals): the prototype, decks and design documents.
                    let earlier = ancestors(plan, &step.id);
                    let preview: BTreeMap<String, String> = crate::preview::sources_from_patches(
                        plan.steps
                            .iter()
                            .filter(|s| earlier.contains(&s.id))
                            .filter_map(|s| match &states[&s.id] {
                                StepState::Done {
                                    patch: Some(patch), ..
                                } => Some(patch.as_str()),
                                _ => None,
                            }),
                    )
                    .into_iter()
                    .map(|(path, bytes)| (path, String::from_utf8_lossy(&bytes).into_owned()))
                    .collect();
                    match choose_approver(step, &agent.peers()) {
                        Ok((approver, name)) => {
                            let refused = approver.and_then(|id| {
                                m365_refusal(agent, ctx, plan, &states, step, &[], &name, &id)
                                    .or_else(|| {
                                        // What it shows holds Microsoft 365 content, or the
                                        // results of a step in a work repository's folder,
                                        // which stay on managed machines (#2311), or those of
                                        // a step for the owner's own peers (#3053).
                                        let own = super::own_peer::kept(plan, step);
                                        let recipients = match own {
                                            true => own_recipients(agent, ctx),
                                            false => fresh_recipients(agent, ctx),
                                        };
                                        let peers = agent.peers();
                                        let in_words = super::managed::issue_in_words(
                                            plan,
                                            &peers,
                                            &live.now(),
                                            &recipients,
                                        );
                                        let carries = super::managed::Carries {
                                            own,
                                            m365: own
                                                || sent_labels(ctx, plan, &states, step, &[])
                                                    .is_some(),
                                            work: super::managed::work_given(
                                                plan,
                                                step,
                                                &peers,
                                                &recipients,
                                                |id| {
                                                    super::managed::work_issue(
                                                        &ctx.issue_texts.get(id),
                                                        &recipients,
                                                    )
                                                    .or_else(|| in_words.clone())
                                                },
                                            ),
                                        };
                                        super::managed::sign_off_refusal(
                                            &name,
                                            &id,
                                            &recipients,
                                            &carries,
                                        )
                                    })
                            });
                            if let Some(why) = refused {
                                let state = fail(why);
                                on_update(&step.id, &state, None);
                                states.insert(step.id.clone(), state);
                                changed = true;
                                continue;
                            }
                            // The owner's knowledge goes to its approver only within its
                            // sharing scope (#1551).
                            let recipients = fresh_recipients(agent, ctx);
                            let receiver = match approver {
                                Some(id) => Receiver::peer(&recipients, squads, &name, &id),
                                None => Receiver::owner(squads),
                            };
                            let (shared, left_out) = match step.for_receiver(&receiver) {
                                Ok(found) => found,
                                Err(e) => {
                                    let state = fail(format!("{e:#}"));
                                    on_update(&step.id, &state, None);
                                    states.insert(step.id.clone(), state);
                                    changed = true;
                                    continue;
                                }
                            };
                            note = kept_note(&left_out, &name);
                            // What its approver, a peer, is shown of the owner's knowledge is
                            // within its scope, and audited (#1551).
                            if let Some(id) = approver {
                                let carried: Vec<_> = shared
                                    .shared
                                    .iter()
                                    .filter(|part| part.at.is_some())
                                    .map(|part| (part.clone(), None))
                                    .collect();
                                shares.audit(ctx, &step.id, &name, &id, &carried);
                            }
                            let prompt = step_prompt_with(&shared, &deps, &issue);
                            let (agent, title) = (agent.clone(), format!("Plan step {}", step.id));
                            // A person reads it: the rule for models is left out.
                            let mut text = approval_text(&prompt);
                            // The Microsoft 365 changes it signs off come first, as they
                            // are made.
                            let shown = change_previews(plan, &states, step);
                            if !shown.is_empty() {
                                text = format!("{}\n---\n\n{text}", shown.join("\n"));
                            }
                            let round = rounds.get(&step.id).copied().unwrap_or(0);
                            if let Some(note) = asked.get(&step.id) {
                                text = format!(
                                    "**Asked again** (round {} of changes): you asked for changes, and the work was done again with your note; its new results are below.\n\n> {}\n\n---\n\n{text}",
                                    round,
                                    note.replace('\n', "\n> ")
                                );
                            }
                            // They may ask for changes while it allows more rounds, and there
                            // is work to do again.
                            let changes = round < step.changes.unwrap_or(DEFAULT_CHANGE_ROUNDS)
                                && !redoable(plan, step, &states).is_empty();
                            let task_id = agent.new_task_id();
                            sent_task = Some(task_id);
                            let sent_back_for =
                                sent_back.get(&step.id).cloned().unwrap_or_default();
                            if let Some(journal) = &ctx.journal {
                                agent.keep_on_exit(task_id);
                                (journal.0)(
                                    &step.id,
                                    &SentStep {
                                        peer: name.clone(),
                                        peer_id: approver.map(|id| id.to_string()),
                                        task_id,
                                        pr_note: None,
                                        skipped: Vec::new(),
                                        merge_attempts: BTreeMap::new(),
                                        reviewed_declines: BTreeMap::new(),
                                        built_on: None,
                                        repo: None,
                                        handed_on_by: Vec::new(),
                                        work: SentWork::Approval {
                                            title: title.clone(),
                                            text: text.clone(),
                                            changes,
                                            round,
                                            superseded: false,
                                            sent_back: sent_back_for.clone(),
                                        },
                                    },
                                );
                            }
                            let ask = crate::agent::ApprovalAsk {
                                title,
                                text,
                                preview,
                                changes,
                            };
                            asked_texts.insert(step.id.clone(), ask.text.clone());
                            // One that waits for you is also told in Microsoft 365, in the
                            // background, when the profile turned that on. Telling it holds
                            // this agent busy until it is sent: it isn't told again after a
                            // restart (#1800).
                            let notice = match &ctx.notices {
                                Some(notices) if approver.is_none() => {
                                    let notice = SignOff {
                                        agent: agent.name().to_owned(),
                                        title: ask.title.clone(),
                                        run: ctx.run_id.clone(),
                                        step: Some(step.id.clone()),
                                        task: None,
                                    };
                                    Some((notices.clone(), notice, agent.try_run_section()))
                                }
                                _ => None,
                            };
                            let approval_steps = approver
                                .is_none()
                                .then(|| signoff_steps(plan, &earlier, &states));
                            let review = delegated_review(
                                plan,
                                step,
                                &earlier,
                                ctx,
                                &sent_back_for,
                                &finished,
                            );
                            let resend = approver.and_then(|id| {
                                super::own_peer::send_check(plan, step, &name, id, ctx, &live)
                            });
                            (
                                name,
                                on_heap(move || async move {
                                    if let Some((notices, notice, section)) = notice {
                                        let (told, title) = (agent.clone(), notice.title.clone());
                                        // The send keeps this closure, and so its section,
                                        // until it ends.
                                        notices.spawn(notice, move |error| {
                                            told.notice_failed(&title, &error);
                                            drop(section);
                                        });
                                    }
                                    agent
                                        .ask_approval(
                                            approver,
                                            task_id,
                                            &ask,
                                            false,
                                            approval_steps,
                                            review,
                                            resend,
                                        )
                                        .await
                                }),
                            )
                        }
                        Err(e) => {
                            let state = StepState::from_error(None, &e);
                            on_update(&step.id, &state, None);
                            states.insert(step.id.clone(), state);
                            changed = true;
                            continue;
                        }
                    }
                } else if let Some(action) = step.availability {
                    let agent = agent.clone();
                    let run = control_run.clone();
                    let report = ctx
                        .retro
                        .clone()
                        .reporting(step.id.clone(), progress_tx.clone());
                    let report = ctx.ledger.watching(&step.id, report);
                    let step = step.clone();
                    (
                        "you".to_owned(),
                        Box::pin(async move {
                            change_availability(&agent, &step, action, run, report).await
                        }),
                    )
                } else if let Some(proposer) = step.applies_changes() {
                    // Made by this agent, once: only the changes you signed off, and only
                    // while the profile allows changes.
                    let signed = if ctx.recipients.workiq_changes {
                        signed_changes(plan, &states, &asked_texts, &agent.id(), step, proposer)
                    } else {
                        Err(format!(
                            "this profile doesn't allow Microsoft 365 changes, so none was made; turn them on with: proofkin workiq changes on{}",
                            ctx.recipients
                                .profile
                                .as_ref()
                                .map(|p| format!(" --profile {p}"))
                                .unwrap_or_default()
                        ))
                    };
                    match signed {
                        Ok((list, digest)) => {
                            if let Some(journal) = &ctx.journal {
                                (journal.0)(
                                    &step.id,
                                    &SentStep {
                                        peer: step.workiq_name(),
                                        peer_id: None,
                                        task_id: agent.new_task_id(),
                                        pr_note: None,
                                        skipped: Vec::new(),
                                        merge_attempts: BTreeMap::new(),
                                        reviewed_declines: BTreeMap::new(),
                                        built_on: None,
                                        repo: None,
                                        handed_on_by: Vec::new(),
                                        work: SentWork::Changes,
                                    },
                                );
                            }
                            // The changes it makes hold this agent busy: none is made again
                            // after a restart.
                            holds = agent.try_run_section();
                            (
                                step.workiq_name(),
                                Box::pin(apply_changes(ctx, step, proposer, list, digest)),
                            )
                        }
                        Err(why) => {
                            let state = fail(why);
                            on_update(&step.id, &state, None);
                            states.insert(step.id.clone(), state);
                            changed = true;
                            continue;
                        }
                    }
                } else if step.is_workiq() {
                    // It names no topics or skills, and its question goes to Work IQ.
                    let prompt = step_prompt_with(step, &deps, &issue);
                    let question = match reworks.remove(&step.id) {
                        Some(rework) => {
                            if legacy_review_progress {
                                again = Some(format!("Making changes {} asked for", rework.by));
                            }
                            let draft = crate::boundary::wrap(
                                "earlier Work IQ answer",
                                rework.previous_answer.as_deref().unwrap_or_default(),
                            );
                            format!(
                                "{prompt}\n\n## Changes asked for\n\n{} reviewed the earlier answer at sign-off {}. Revise it as requested:\n\n{}\n\n{draft}",
                                rework.by,
                                rework.signoff,
                                review_note(&rework),
                            )
                        }
                        None => prompt,
                    };
                    // The question it asks Work IQ holds this agent busy until it is answered.
                    holds = agent.try_run_section();
                    (
                        step.workiq_name(),
                        Box::pin(ask_workiq(ctx, step, crate::boundary::guard(&question))),
                    )
                } else {
                    // Refused by a peer installing an upgrade: it goes again once the peer
                    // is back (#1264).
                    if matches!(states[&step.id], StepState::WaitingForPeer { .. })
                        && upgrade_waits
                            .get(&step.id)
                            .is_some_and(|wait| !wait.ready(&agent.peers()))
                    {
                        continue;
                    }
                    // Handed on from a peer waiting to upgrade (#2898), it goes to none of the
                    // members its rounds may not go to, as they are now, whether to the member
                    // picked or, once that one can't take it, as its target places it. Nor does
                    // one moved for a failed sign-in go where it would fail again (#4476).
                    let drain_blocked = match routes
                        .get(&step.id)
                        .and_then(|route| route.member.as_ref())
                    {
                        Some(member)
                            if member.drained_from.is_some() || member.sign_in.is_some() =>
                        {
                            let peers: Vec<PeerInfo> = agent
                                .peers()
                                .into_iter()
                                .filter(|p| agent.departure(&p.name).is_none())
                                .collect();
                            let waits = agent.upgrade_waits_by_name();
                            let mut blocked = drain_left_out(member, step, &peers, squads, &waits);
                            let pull = routes.get(&step.id).and_then(|route| route.pull.as_ref());
                            if let Some(pull) = pull {
                                blocked
                                    .extend(signed_out_members(member, step, pull, &peers, squads));
                                // It waits for its peer to come back from its upgrade rather
                                // than go to another member where its sign-in fails too.
                                let upgrades = upgrade_waits
                                    .get(&step.id)
                                    .is_some_and(|wait| wait.peer == member.peer);
                                if upgrades && blocked.is_empty() {
                                    let provider = round_provider(pull, step);
                                    blocked = peers
                                        .iter()
                                        .filter(|peer| peer.name != member.peer)
                                        .filter(|peer| round_signed_out(provider, peer).is_some())
                                        .map(|peer| peer.name.clone())
                                        .collect();
                                }
                            }
                            blocked
                        }
                        _ => Vec::new(),
                    };
                    let drain_tried: Vec<String> = match routes.get_mut(&step.id) {
                        Some(route) => drain_blocked
                            .iter()
                            .filter(|name| route.tried.insert((*name).clone()))
                            .cloned()
                            .collect(),
                        None => Vec::new(),
                    };
                    let route = routes.get(&step.id);
                    // Moved for a round its peer couldn't start (#1670), or, queued on its member,
                    // to one that can start it now (#1714), it goes to the member the boss picked
                    // while that one can take it, unless its owner moved it off that squad since;
                    // else as its target places it. Nor to one whose provider's sign-in failed
                    // since (#4476). The choice is kept on the heap: it would
                    // otherwise be part of the run's future, across the awaits below (#1532).
                    let picked = route
                        .and_then(|route| route.member.as_ref())
                        .filter(|member| !drain_blocked.contains(&member.peer))
                        .filter(|member| {
                            let peers = agent.peers();
                            let peer = peers.iter().find(|p| p.name == member.peer);
                            peer.is_none_or(|peer| signed_out(step, peer).is_none())
                        })
                        .and_then(|member| member.step(step))
                        .map(|to_member| pick_for_step(&to_member, &states, route, &history))
                        .filter(Result::is_ok)
                        .unwrap_or_else(|| pick_for_step(step, &states, route, &history))
                        .map(Box::new);
                    // Its peer is there again: away later, it has the whole grace again.
                    if !matches!(&picked, Err(error) if error.is::<PeerGone>()) {
                        upgrade_aways.0.remove(&step.id);
                    }
                    if let Some(route) = routes.get_mut(&step.id) {
                        for name in &drain_tried {
                            route.tried.remove(name);
                        }
                    }
                    let route = routes.get(&step.id);
                    // A pull request step whose branch's member is away, or installs or
                    // restarts onto an upgrade, waits for it rather than fail at once (#2111): up
                    // to the grace a running step's peer has to come back, then it fails as
                    // before. One that waits for something else already goes on waiting so.
                    let waits_already = picked.as_ref().err().is_some_and(|error| {
                        pause_wait(error).is_some() || waits_for_member(error)
                    });
                    // Resumed, it doesn't wait for that member again (#2176): on a squad, the
                    // step that made its branch is made again from its kept work on a member that
                    // can take it, and it opens its pull request from that branch. While none
                    // connected can make it, as when the member left once the resume was checked,
                    // it waits for that member below (#4013). The squad is as it is now.
                    let mut cant_remake = false;
                    if pull.is_none()
                        && ctx.resume.kept_branches.contains(&step.id)
                        && let Some(held) = remakes::away_holder(
                            agent,
                            plan,
                            original,
                            &step.target,
                            &states,
                            squads,
                        )
                        && other_makes(agent, plan, original, &step.target, &held.0, &live.now())
                        && let Some(made) = plan.steps.iter().find(|s| s.id == held.0.source)
                        && let Some(StepState::Done {
                            patch: Some(patch), ..
                        }) = states.get(&held.0.source)
                    {
                        let patch = patch.clone();
                        let remade = Step {
                            target: step.target.clone(),
                            ..made.clone()
                        };
                        // The boss's own resume, or a step the resume's check said waits for that
                        // member, waits for it meanwhile, not for one that is paused, say, and
                        // isn't spent while it may come back (#4013).
                        let waits = (ctx.resume.automatic
                            || ctx.resume.held_branches.contains(&step.id))
                            && held.1 != Presence::Gone;
                        let mut tried = HashSet::from([held.0.peer.clone()]);
                        if waits {
                            let kept = &states[&held.0.source];
                            tried.extend(remakes::may_not_receive(
                                agent, ctx, plan, &states, &remade, kept,
                            ));
                        }
                        let route = StepRoute {
                            tried,
                            remake: true,
                            ..StepRoute::default()
                        };
                        let unplaced =
                            pick_for_step(&remade, &states, Some(&route), &history).err();
                        cant_remake = unplaced.is_some() && waits;
                        if !cant_remake {
                            holder_waits.end(&step.id);
                            let failed = unplaced.filter(|error| {
                                pause_wait(error).is_none() && !waits_for_member(error)
                            });
                            if let Some(error) = failed {
                                let mut state = StepState::from_error(None, &error);
                                if let StepState::Failed { error, .. } = &mut state {
                                    *error = remakes::unplaced(&held.0, held.1, error);
                                }
                                on_update(&step.id, &state, None);
                                states.insert(step.id.clone(), state);
                            } else {
                                let source = held.0.source.clone();
                                let before = states[&source].clone();
                                holder_waits.remakes.start(&step.id, held, patch, before);
                                targets.insert(source.clone(), step.target.clone());
                                routes.insert(source.clone(), route);
                                on_update(&source, &StepState::Waiting, None);
                                states.insert(source, StepState::Waiting);
                                if let Some(text) = holder_waits.remakes.waited_for(&step.id) {
                                    wait_for_peer(&step.id, &mut states, text, &mut on_update);
                                }
                            }
                            changed = true;
                            continue;
                        }
                    }
                    // In a block, so what it knows of that member isn't kept across the awaits
                    // below, in the run's future (#1532).
                    {
                        // On a squad, what the other members wait for, a pause say, doesn't count
                        // while the only one that can take the step is away.
                        let squad = matches!(step.target, Target::Squad(_));
                        let holder = pull
                            .is_none()
                            .then(|| holder_of(plan, original, &step.target, &states, squads))
                            .flatten()
                            .map(|holder| {
                                let presence = presence(agent, &holder);
                                (holder, presence)
                            })
                            .filter(|(holder, presence)| {
                                !waits_already || (squad && disconnected(agent, holder, *presence))
                            });
                        let held = holder.clone();
                        // The boss's own resume waits longer for it before it is the owner's
                        // (#4013).
                        let patience = match &held {
                            Some((holder, _)) if ctx.resume.automatic => patience(agent, holder),
                            _ => Patience::from(agent.step_task_grace()),
                        };
                        let placed = picked.as_ref().ok().map(|choice| choice.peer.name.as_str());
                        let look = holder_waits.look(&step.id, holder, placed, patience.clone());
                        let waited = match look {
                            Look::Go => None,
                            Look::Wait(text) => {
                                line.look(step, squads, &agent.peers(), None);
                                let hint = held.and_then(|(holder, at)| holder.hint(at));
                                wait_for_holder(&step.id, &mut states, text, hint, &mut on_update);
                                continue;
                            }
                            Look::GaveUp { since } => Some(since),
                        };
                        let gave_up = waited.is_some();
                        // Its branch's member didn't come back in time, or is no longer on the
                        // allowlist, and no member can take it: it fails, on a squad saying how
                        // a resume ships it from the kept work on another member (#2176), and in
                        // the boss's own resume since when that member has been away, also while
                        // that member is connected, its upgrade still going on (#4013).
                        let gone = held
                            .as_ref()
                            .is_some_and(|(_, presence)| *presence == Presence::Gone);
                        let automatic = ctx.resume.automatic;
                        if fails(picked.is_ok(), gave_up, gone, squad, automatic) {
                            let mut state = match &picked {
                                Err(error) => StepState::from_error(None, error),
                                Ok(_) => StepState::failed(None, String::new()),
                            };
                            let stayed_away = waited.filter(|_| automatic && !gone);
                            if (squad || stayed_away.is_some())
                                && let Some((held, presence)) = &held
                                && let StepState::Failed {
                                    error,
                                    machine_stop,
                                    ..
                                } = &mut state
                            {
                                let kept = matches!(
                                    states.get(&held.source),
                                    Some(StepState::Done { patch: Some(_), .. })
                                );
                                // As the resume's plan check will say (#4013).
                                let ships = || {
                                    let target = &step.target;
                                    squad
                                        && !cant_remake
                                        && other_makes(
                                            agent,
                                            plan,
                                            original,
                                            target,
                                            held,
                                            &live.now(),
                                        )
                                };
                                let elsewhere = if !kept {
                                    Elsewhere::NoPatch
                                } else if ships() {
                                    Elsewhere::Ships
                                } else {
                                    Elsewhere::CantMake
                                };
                                *error = if let Some(since) = stayed_away {
                                    // It is its owner's now, not another automatic resume's.
                                    *machine_stop = None;
                                    let away = patience.away_for(since);
                                    held.stayed_away(&step.id, *presence, elsewhere, away)
                                } else {
                                    held.stopped(&step.id, *presence, elsewhere)
                                };
                            }
                            on_update(&step.id, &state, None);
                            states.insert(step.id.clone(), state);
                            changed = true;
                            continue;
                        }
                    }
                    // Its peer is gone on purpose (#1309): why, if it waits here for its
                    // squad or its owner rather than for that peer.
                    let gone_why = picked.as_ref().err().and_then(|error| {
                        peer_gone
                            .get(&step.id)
                            .cloned()
                            .or_else(|| match &step.target {
                                Target::Peer(name)
                                    if error.is::<PeerGone>() && step.fallback.is_none() =>
                                {
                                    gone_peer(agent, step, name)
                                }
                                _ => None,
                            })
                    });
                    let peer = match picked {
                        Ok(choice) => {
                            // It takes the member in its turn: after the steps ahead of it in the
                            // boss's line that would take that member (#1839).
                            if let Some(text) =
                                line.look(step, squads, &agent.peers(), Some(&choice.peer))
                            {
                                wait_for_turn(&step.id, &mut states, text, &mut on_update);
                                continue;
                            }
                            peer_gone.remove(&step.id);
                            note = choice.note;
                            reason = choice.why;
                            Box::new(choice.peer)
                        }
                        // Its pinned peer's provider refused its model a short while ago
                        // (#1963): with a fallback squad, it goes there at once.
                        Err(error)
                            if error.is::<ModelWait>()
                                && step.fallback.is_some()
                                && matches!(step.target, Target::Peer(_))
                                && !targets.contains_key(&step.id) =>
                        {
                            let squad = step.fallback.as_ref().expect("a fallback").squad.clone();
                            let to = Target::Squad(squad);
                            let why = error
                                .downcast_ref::<ModelWait>()
                                .map(|wait| wait.why.clone())
                                .unwrap_or_default();
                            routes.entry(step.id.clone()).or_default().moved = Some(why);
                            targets.insert(step.id.clone(), to.clone());
                            ctx.moves.move_step(&step.id, to);
                            changed = true;
                            continue;
                        }
                        // Its peer drains: it waits here for the upgrade (#4163).
                        Err(error) if error.is::<UpgradeHold>() => {
                            line.look(step, squads, &agent.peers(), None);
                            let text = error.to_string();
                            wait_for_upgrade(&step.id, &mut states, text, &mut on_update);
                            continue;
                        }
                        Err(error) if pause_wait(&error).is_some() => {
                            line.look(step, squads, &agent.peers(), None);
                            let text = pause_wait(&error).expect("paused peer");
                            wait_for_peer(&step.id, &mut states, text, &mut on_update);
                            continue;
                        }
                        // Every member's folder is busy: it waits here for the first that
                        // frees up (#1286).
                        Err(error) if error.is::<FolderWait>() => {
                            line.look(step, squads, &agent.peers(), None);
                            let text = error.to_string();
                            wait_for_folder(&step.id, &mut states, text, &mut on_update);
                            continue;
                        }
                        // A check whose only members besides the one that did its work are kept
                        // off this machine waits here for one elsewhere (#1671).
                        Err(error) if error.is::<IndependentWait>() => {
                            line.look(step, squads, &agent.peers(), None);
                            let text = error.to_string();
                            wait_for_independent(&step.id, &mut states, text, &mut on_update);
                            continue;
                        }
                        // Its peer is away only to restart onto the upgrade it waits for: with a
                        // fallback of its own, its `move-after=` ends the wait.
                        Err(error)
                            if error.is::<PeerGone>()
                                && restarts_for(agent, step, &states[&step.id])
                                && ((step.fallback.is_some()
                                    && !targets.contains_key(&step.id))
                                    || upgrading_peer(step, &states[&step.id]).is_some_and(
                                        |peer| {
                                            let grace = agent.step_task_grace();
                                            upgrade_aways.waits(&step.id, peer, grace)
                                        },
                                    )) =>
                        {
                            continue;
                        }
                        // A pinned step whose peer isn't connected goes to its fallback.
                        Err(error)
                            if error.is::<PeerGone>()
                                && step.fallback.is_some()
                                && !targets.contains_key(&step.id) =>
                        {
                            let squad = step.fallback.as_ref().expect("a fallback").squad.clone();
                            let to = Target::Squad(squad);
                            // A peer gone on purpose: if no member can take it, it waits here
                            // for one (#1309).
                            let left = match &step.target {
                                Target::Peer(name) => gone_peer(agent, step, name),
                                _ => None,
                            };
                            let said = left.clone().unwrap_or_else(|| format!("{error:#}"));
                            if let Some(why) = left {
                                peer_gone.insert(step.id.clone(), why);
                            }
                            routes.entry(step.id.clone()).or_default().moved = Some(said);
                            targets.insert(step.id.clone(), to.clone());
                            ctx.moves.move_step(&step.id, to);
                            changed = true;
                            continue;
                        }
                        // Its peer is gone on purpose (#1309): it waits here for a member of
                        // its squad, or for its owner to move it, saying why.
                        Err(error) if gone_why.is_some() => {
                            let why = gone_why.unwrap_or_default();
                            let text = gone_wait(&why, step, Some(&error));
                            peer_gone.insert(step.id.clone(), why);
                            wait_for_peer(&step.id, &mut states, text, &mut on_update);
                            continue;
                        }
                        // A pinned step whose peer isn't connected waits for it, and moves to its
                        // folder's squad if it stays away (#1943). One its peer refused while
                        // installing an upgrade waits for it as before (#1264).
                        Err(error)
                            if error.is::<PeerGone>()
                                && !targets.contains_key(&step.id)
                                && !upgrade_waits.contains_key(&step.id)
                                && away.contains_key(&step.id)
                                && on_allowlist(step) =>
                        {
                            let peer = match &step.target {
                                Target::Peer(peer) => peer.as_str(),
                                _ => "its peer",
                            };
                            // Its Dev Box is woken while it waits, its card saying how that
                            // goes (#886).
                            let error = super::devbox_waits::pinned_wait(agent, peer, error);
                            let text = super::away::waiting_text(&error, peer, &away[&step.id]);
                            pin_waits.count_grace(&step.id, &mut upgrade_aways);
                            wait_for_peer(&step.id, &mut states, text, &mut on_update);
                            continue;
                        }
                        // Its peer went away while it waited for its upgrade, and it has no
                        // squad to go to: it stops once the peer had its grace to come back.
                        Err(error)
                            if error.is::<PeerGone>()
                                && upgrading_peer(step, &states[&step.id]).is_some() =>
                        {
                            let peer = upgrading_peer(step, &states[&step.id]).expect("its peer");
                            if !upgrade_aways.waits(&step.id, peer, agent.step_task_grace())
                                && let Some(state) = upgrade_aways.gave_up(&step.id)
                            {
                                on_update(&step.id, &state, None);
                                states.insert(step.id.clone(), state);
                                changed = true;
                            }
                            continue;
                        }
                        Err(error)
                            if error.is::<PeerGone>()
                                && matches!(states[&step.id], StepState::WaitingForPeer { .. }) =>
                        {
                            continue;
                        }
                        // Its peer stopped a round of it to upgrade (#4476), and no other member
                        // can take that over while it is away: it waits for it, up to its grace.
                        Err(_)
                            if pull.is_some()
                                && upgrade_waits.get(&step.id).is_some_and(|wait| !wait.over())
                                && matches!(states[&step.id], StepState::WaitingForPeer { .. }) =>
                        {
                            continue;
                        }
                        Err(e) => {
                            let state = StepState::from_error(None, &e);
                            on_update(&step.id, &state, None);
                            states.insert(step.id.clone(), state);
                            changed = true;
                            continue;
                        }
                    };
                    // Earlier work goes with its Microsoft 365 labels, even on a handoff.
                    let rework = reworks.get(&step.id);
                    let mut again_labels = rework.map(|r| r.labels.clone()).unwrap_or_default();
                    if let Some(kept) = route.and_then(|route| route.kept.as_ref()) {
                        again_labels = union_labels(&again_labels, &kept.labels);
                    }
                    // So does kept work made again (#2176).
                    if let Some(labels) = holder_waits.remakes.labels(&step.id) {
                        again_labels = union_labels(&again_labels, &labels);
                    }
                    if let Some(why) = m365_refusal(
                        agent,
                        ctx,
                        plan,
                        &states,
                        step,
                        &again_labels,
                        &peer.name,
                        &peer.id,
                    ) {
                        let state = StepState::failed(Some(peer.name), why);
                        on_update(&step.id, &state, None);
                        states.insert(step.id.clone(), state);
                        changed = true;
                        continue;
                    }
                    let release = match releases::recheck(
                        skills.as_deref(),
                        step,
                        &peer,
                        planned_releases.get(&step.id),
                    ) {
                        Ok(release) => release,
                        Err(why) => {
                            let state = StepState::failed(Some(peer.name), why);
                            on_update(&step.id, &state, None);
                            states.insert(step.id.clone(), state);
                            changed = true;
                            continue;
                        }
                    };
                    // The owner's knowledge goes to this peer only within its sharing scope
                    // (#1551), or once the owner approves it beyond it: until then the step
                    // waits, and what is refused is left out of its prompt. Only the step is
                    // kept while its Work IQ search runs, on the heap.
                    let gated = {
                        let recipients = fresh_recipients(agent, ctx);
                        let receiver = Receiver::peer(&recipients, squads, &peer.name, &peer.id);
                        shares.gate(ctx, step, &receiver, &peer.id)
                    };
                    let sent = match gated {
                        Ok(Gate::Send(sent, said)) => {
                            if let Some(said) = said {
                                note = Some(match note.take() {
                                    Some(note) => format!("{note}; {said}"),
                                    None => said,
                                });
                            }
                            sent
                        }
                        Ok(Gate::Wait(text)) => {
                            wait_for_approval(&step.id, &mut states, text, &mut on_update);
                            continue;
                        }
                        Ok(Gate::Stop(why)) => {
                            let state = StepState::failed(Some(peer.name), why);
                            on_update(&step.id, &state, None);
                            states.insert(step.id.clone(), state);
                            changed = true;
                            continue;
                        }
                        Err(e) => {
                            let state = StepState::failed(Some(peer.name), format!("{e:#}"));
                            on_update(&step.id, &state, None);
                            states.insert(step.id.clone(), state);
                            changed = true;
                            continue;
                        }
                    };
                    let step: &Step = &sent.step;
                    let prompt = step_prompt_with(step, &deps, &issue);
                    let (prompt, context) = if step.workiq.is_empty() {
                        (prompt, None)
                    } else {
                        ctx.retries
                            .doing("searching Work IQ for", Some(&original.id));
                        // Boxed: awaited here, its future would be part of the run's (#1532).
                        let searched =
                            Box::pin(search_work(agent, ctx, step, &peer, &mut |id, state| {
                                on_update(id, state, None);
                            }))
                            .await;
                        ctx.retries.doing("starting", Some(&original.id));
                        match searched {
                            Ok(work) => {
                                let full =
                                    step_prompt_with(step, &deps, &format!("{issue}{}", work.text));
                                // Where it is in the prompt, so the peer's signed evidence
                                // records its hash.
                                let at = (!work.text.is_empty())
                                    .then(|| full.find(&work.text))
                                    .flatten();
                                let context = at.map(|start| crate::evidence::ContextRef {
                                    source: "workiq".to_owned(),
                                    start,
                                    len: work.text.len(),
                                    results: work.kept,
                                    labels: work.labels.clone(),
                                });
                                (full, context)
                            }
                            Err(e) => {
                                let state = StepState::failed(Some(peer.name), format!("{e:#}"));
                                on_update(&step.id, &state, None);
                                states.insert(step.id.clone(), state);
                                changed = true;
                                continue;
                            }
                        }
                    };
                    let mut task = LlmTask::new(step.provider, prompt.clone())
                        .with_checks(step.checks.clone(), fan_in::attempts(step));
                    if step.runs_model() {
                        // The files its step names as files it changes: of a repository's
                        // `.proofkin/`, its model may change those and no other (#2300).
                        task.changes = super::waits::files_changed(step.own_text())
                            .into_iter()
                            .collect();
                        let before = ancestors(plan, &step.id);
                        // A moved step's pull request steps follow it to its peer (#1050).
                        let moved = targets.contains_key(&step.id);
                        let pr_routes = PullRequestRoutes::new(plan, squads);
                        task.refresh_before_start =
                            plan.steps.iter().any(|s| s.pr && before.contains(&s.id));
                        task.for_pull_request = plan.steps.iter().any(|later| {
                            later.pr
                                && (moved || pr_routes.includes(later, &peer))
                                && pr_sources(plan, later)
                                    .iter()
                                    .any(|source| source.id == step.id)
                        });
                        task.work_required_by = plan.steps.iter().find_map(|later| {
                            let applies = later.runs_model() && later.apply.contains(&step.id);
                            let opens = || {
                                later.pr
                                    && (moved || pr_routes.includes(later, &peer))
                                    && pr_branch_sources(plan, later)
                                        .iter()
                                        .any(|source| source.id == step.id)
                            };
                            (applies || opens()).then(|| later.id.clone())
                        });
                    }
                    // The checks the folder's pull request CI also runs: left to that CI, or
                    // run on the worker, as the plan or the profile says for its folder.
                    if task.for_pull_request {
                        // A check changed that times out may be left to that CI too (#2790).
                        task.timeouts_to_ci = true;
                        task.left_to_ci_warnings = true;
                        let mode = checks_mode(step.share.as_deref());
                        let left = left_to_ci(mode, &peer, step, &history);
                        if !left.is_empty() {
                            task.checks.retain(|name| !left.contains(name));
                            let said =
                                format!("{} {}", left.join(", "), crate::evidence::LEFT_TO_CI);
                            note = Some(match note.take() {
                                Some(note) => format!("{note}; {said}"),
                                None => said,
                            });
                            task.left_to_ci = left;
                        }
                    }
                    // A check whose files the step's change doesn't touch is signed as not
                    // affected, unrun, unless the step or the plan conventions of its folder's
                    // repository force it (#2884).
                    if !task.checks.is_empty() {
                        task.skips_unaffected = true;
                        task.forced = match &ctx.owner_profile {
                            Some(profile) => Linked::of_plan(profile, plan).forced(
                                step,
                                std::slice::from_ref(&*peer),
                                squads,
                            ),
                            None => step.force.clone(),
                        };
                        task.forced.retain(|name| task.checks.contains(name));
                    }
                    task.context = context.into_iter().collect();
                    // What it holds, so its worker marks what it learns from it.
                    task.m365 =
                        sent_labels(ctx, plan, &states, step, &again_labels).unwrap_or_default();
                    task.mcp = step.mcp.clone();
                    task.read_only = step.read_only;
                    task.model = step.model.clone();
                    task.effort = step.effort.clone();
                    // A fan-in whose checks fail on the joined work tries again on the plan's
                    // code model (#2974).
                    task.join_retry = fan_in::join_retry(plan, step);
                    task.context_window = step.context_window.clone();
                    task.title = Some(crate::llm::title_of(step.own_text()));
                    let repo = original
                        .share
                        .as_deref()
                        .and_then(|f| peer.shares.iter().find(|s| s.name == f))
                        .and_then(|s| s.repo.as_deref());
                    let worked_in = (original.share.as_deref())
                        .and_then(|folder| StepRepo::of_folder(&peer, folder));
                    step_repos.insert(step.id.clone(), worked_in.clone());
                    // A step working on an issue commits with the issue's title.
                    task.subject = issue_subject(&ctx.issue_texts.get(&step.id), repo);
                    task.issues = if step.pr {
                        let places = (ctx.owner_profile.as_ref())
                            .filter(|_| plan.names_issues())
                            .map(|profile| {
                                let peers = agent.peers();
                                crate::tracker::work_repositories(profile, plan, &peers, squads)
                                    .issues
                            });
                        pr_task_issues(
                            plan,
                            original,
                            &states,
                            &peer.name,
                            repo,
                            &ctx.issues,
                            places.as_ref(),
                        )
                    } else {
                        commit_issues(plan, original, repo, &ctx.issues)
                    };
                    // The agent it acts as: a factory agent by its release (prepare() names it).
                    task.agent = step.agent.clone().filter(|_| !step.is_workiq());
                    // The release it is pinned to, as just checked: its member records it.
                    match &release {
                        Some(release) => {
                            sent_releases.insert(step.id.clone(), release.clone());
                        }
                        None => {
                            sent_releases.remove(&step.id);
                        }
                    }
                    task.release = release;
                    // With skills of its own, the worker leaves out its folder's; its
                    // repository's skills take the place of those of the same name.
                    task.skills = step.skills.clone();
                    task.skill_sections = step.skill_sections.clone();
                    // The images it carries (#1401): with its task only, to the peer that runs
                    // it; never with other steps' tasks, nor with its results.
                    if step.runs_model() {
                        match ctx.images.read(&step.id) {
                            Ok(images) => task.images = images,
                            Err(e) => {
                                let state = fail(format!("its images: {e:#}"));
                                on_update(&step.id, &state, None);
                                states.insert(step.id.clone(), state);
                                changed = true;
                                continue;
                            }
                        }
                    }
                    // The documents, topics and links it carries (#1840: an idea's, on the steps
                    // that start a stage's plan from it), in its prompt as external content, to
                    // this peer only as far as it may have them (a topic within its sharing
                    // scope, Microsoft 365 content within its grant); never with other steps'
                    // tasks, nor with its results.
                    let attached = if step.runs_model() {
                        let attached = ctx.images.attached(&step.id).and_then(|attached| {
                            if attached.is_empty() {
                                return Ok(attached);
                            }
                            let Some(profile) = &ctx.owner_profile else {
                                bail!("a run without its owner's profile carries none");
                            };
                            let recipients = fresh_recipients(agent, ctx);
                            let runner = crate::attachments::Runner {
                                name: &peer.name,
                                id: &peer.id,
                                recipients: &recipients,
                                squads,
                            };
                            match crate::attachments::refusal(
                                &attached,
                                &profile.knowledge(),
                                &runner,
                            ) {
                                Some(why) => bail!("{why}"),
                                None => Ok(attached),
                            }
                        });
                        match attached {
                            Ok(attached) => attached,
                            Err(e) => {
                                let why = format!("its attachments: {e:#}");
                                let state = StepState::failed(Some(peer.name.clone()), why);
                                on_update(&step.id, &state, None);
                                states.insert(step.id.clone(), state);
                                changed = true;
                                continue;
                            }
                        }
                    } else {
                        Vec::new()
                    };
                    if !attached.is_empty() {
                        task.prompt = format!(
                            "{}\n\n## Attached to the idea\n\n{}",
                            task.prompt,
                            crate::attachments::prompt(&attached)
                        );
                        task.m365 =
                            union_labels(&task.m365, &crate::attachments::labels(&attached));
                    }
                    if let Some(share) = &step.share {
                        task = task.in_share(share.clone());
                    }
                    // Made again from its kept work (#2176): that work, all of it, is its patch.
                    let kept_work = holder_waits.remakes.work(&step.id);
                    // The work of the step it applies; a fan-in's worker merges the others'
                    // onto the first's, in order (#2309).
                    let runs_dir = ctx.recipients.runs_dir.as_deref();
                    let earlier_run =
                        |base: &str| runs_dir.and_then(|dir| base_patch(dir, base).ok());
                    let mut started_from = None;
                    // Whose work its patch is, by the id [`fan_in::may_change`] takes: the step it
                    // applies, the earlier run's it starts from, or its own earlier work.
                    let mut patch_from = None;
                    match fan_in::applied_work(plan, step, &states, earlier_run) {
                        Ok((patch, fan_in, from)) => {
                            task.patch = patch;
                            task.fan_in = fan_in;
                            started_from = Some(from);
                            patch_from = step.apply.first().cloned();
                        }
                        Err(missing) if kept_work.is_none() => {
                            let state = fail(format!(
                                "step {missing} left no patch to apply (it changed nothing, or its folder isn't shared with --worktrees)"
                            ));
                            on_update(&step.id, &state, None);
                            states.insert(step.id.clone(), state);
                            changed = true;
                            continue;
                        }
                        Err(_) => {}
                    }
                    // It starts from an earlier run's work, merged or not.
                    if let Some(base) = step.base.as_ref().filter(|_| kept_work.is_none()) {
                        let patch = match ctx.recipients.runs_dir.as_deref() {
                            Some(dir) => base_patch(dir, base),
                            None => Err(anyhow!("this run has no evidence runs to start from")),
                        };
                        match patch {
                            Ok(patch) => {
                                task.patch = Some(patch);
                                patch_from = Some(format!("base={base}"));
                            }
                            Err(e) => {
                                let state = fail(format!("base={base}: {e:#}"));
                                on_update(&step.id, &state, None);
                                states.insert(step.id.clone(), state);
                                changed = true;
                                continue;
                            }
                        }
                    }
                    // Done again for the changes a sign-off's approver asked for, or for what a
                    // failed step found in its work: from its earlier work, with their note. A
                    // fan-in's earlier work has the work it joined already.
                    if let Some(rework) = rework {
                        if rework.patch.is_some() {
                            task.fan_in = None;
                            started_from = None;
                            patch_from = Some(step.id.clone());
                            goes_on = true;
                            peer_reviewing.goes_on_from(&step.id, rework.made_by.clone());
                        }
                        task.patch = rework.patch.clone().or(task.patch.take());
                        task.prompt = format!("{}\n\n{}", task.prompt, rework_text(rework));
                        if legacy_review_progress || !rework.found.is_empty() {
                            again = Some(rework_progress(rework));
                        }
                    }
                    // Its member commits that work as it was, without its model, unless it no
                    // longer applies cleanly.
                    if let Some((patch, card)) = kept_work {
                        task.patch = Some(patch);
                        task.fan_in = None;
                        task.kept_work = true;
                        started_from = None;
                        patch_from = Some(step.id.clone());
                        goes_on = true;
                        again = Some(card);
                        let makers = holder_waits.remakes.makers(&step.id);
                        peer_reviewing.goes_on_from(&step.id, makers);
                    }
                    let route = routes.get(&step.id);
                    let handoff = route.and_then(|route| route.handoff.clone());
                    if let Some(kept) = route.and_then(|route| route.kept.as_ref())
                        && let Some(handoff) = &handoff
                    {
                        task.prompt = format!(
                            "{}\n\n{}",
                            task.prompt,
                            handoff.prompt(kept.patch.is_some())
                        );
                        // Its diff includes any earlier work applied to the stopped task.
                        if kept.patch.is_some() {
                            task.fan_in = None;
                            started_from = None;
                            patch_from = Some(step.id.clone());
                            goes_on = true;
                            peer_reviewing.goes_on_from(&step.id, vec![kept.by.clone()]);
                        }
                        task.patch = kept.patch.clone().or(task.patch.take());
                    }
                    // Tried again now (#2962), or resumed (#4837): it goes on from the work its
                    // timeout cut short, given to it as a patch if there is one, unless what it
                    // builds on was done again since, as for what a review found.
                    let mut taken_up = None;
                    let from_own = patch_from.as_deref() == Some(step.id.as_str());
                    if rework.is_some() || from_own {
                        ctx.retries.given(&step.id, from_own);
                    } else {
                        if let Some(from) = &started_from {
                            ctx.retries.starts_from(step, from);
                        }
                        let refusal = || left_work::refusal(&peer, step);
                        taken_up = ctx.retries.placed(&step.id, &peer.name, runs_dir, refusal);
                        goes_on |= taken_up.is_some();
                    }
                    if rework.is_none()
                        && !ctx.retries.now().as_patch(&step.id)
                        && let Some(retried) = ctx.retries.of(&step.id)
                        && retried.work.progressed()
                    {
                        task.prompt = format!("{}\n\n{}", task.prompt, retried.prompt());
                        goes_on = true;
                    }
                    // Of `.proofkin/`, the earlier work it starts from may change the files the
                    // steps that made it changed and named, as the plan allowed them to (#2795,
                    // #2899): never those of the plan's other steps, nor names their own work
                    // didn't use. What each changed is what the boss kept of its work: its own
                    // earlier work, which it is done again from, or the others' done states; one
                    // whose work it can't read back that way lets it change none.
                    let own_earlier = (patch_from.as_deref() == Some(step.id.as_str()))
                        .then(|| task.patch.clone())
                        .flatten()
                        .or_else(|| taken_up.as_ref().map(|(_, patch)| patch.clone()));
                    let kept_patch = |id: &str| -> anyhow::Result<Option<String>> {
                        if id == step.id {
                            return Ok(own_earlier.clone());
                        }
                        match states.get(id) {
                            Some(StepState::Done {
                                patch: Some(patch), ..
                            }) => Ok(Some(patch.clone())),
                            Some(StepState::Done { evidence, .. })
                                if !evidence.as_ref().is_some_and(|e| {
                                    e.git.as_ref().is_some_and(|g| g.commit.is_some())
                                }) =>
                            {
                                Ok(None)
                            }
                            Some(StepState::Done { .. }) => {
                                Err(anyhow!("step {id} made a commit the boss kept no patch of"))
                            }
                            _ => Err(anyhow!("step {id} isn't done")),
                        }
                    };
                    let earlier_work = |base: &str| match runs_dir {
                        Some(dir) => super::finished_runs::base_work(dir, base),
                        None => Err(anyhow!("this run has no evidence runs to start from")),
                    };
                    let recorded = fan_in::Recorded {
                        patch: &kept_patch,
                        base: &earlier_work,
                    };
                    let named =
                        fan_in::name_makers(plan, &mut task, patch_from.as_deref(), &recorded);
                    if let Err(e) = named {
                        let why = format!("the files the work it starts from may change: {e:#}");
                        let state = fail(why);
                        on_update(&step.id, &state, None);
                        states.insert(step.id.clone(), state);
                        changed = true;
                        continue;
                    }
                    if let Some((work, patch)) = taken_up {
                        task.taken_up = Some(Box::new(TakenUp {
                            member: work.peer,
                            patch,
                            changes: fan_in::may_change(plan, &step.id, &recorded)
                                .unwrap_or_default(),
                        }));
                    }
                    started = Started::of(&task);
                    // Work it goes on with from an earlier task keeps what that one's started
                    // from.
                    if let Some(from) = started_from {
                        built_on.insert(step.id.clone(), from);
                    }
                    if rework.is_some() || handoff.is_some() || !attached.is_empty() {
                        let guarded = crate::boundary::guard(&task.prompt);
                        let shift = guarded.len() - task.prompt.len();
                        for context in &mut task.context {
                            context.start += shift;
                        }
                        task.prompt = guarded;
                    }
                    if step.runs_model() {
                        task.prompt += NOT_DONE_NOTE;
                    }
                    if let Some(levels) = step.team {
                        task.team = Some(crate::team::TeamRequest {
                            levels,
                            chain: chain.clone(),
                            brief: step.own_text().to_owned(),
                        });
                        task.record_pull_request_checks = record_pull_request_checks;
                    }
                    if step.pr {
                        let ask = pull
                            .and_then(|pull| pull.ask(step, &peer))
                            .map_or_else(|| pr_ask(plan, original, &states, &peer.name), Ok);
                        // A release's bump opens it only while its owner lets it (#4742).
                        match may_open(ctx, step, &peer).and(ask) {
                            Ok(mut ask) => {
                                // Its own labels, then those the plan conventions of its
                                // folder's repository give its pull requests, as this boss's
                                // clone of the repository has them. A pull request it takes
                                // over keeps them: the boss waits for the checks they start,
                                // and a failed one gets a CI-fix round (#1646).
                                if let Some(profile) = &ctx.owner_profile {
                                    ask.labels = Linked::of_plan(profile, plan).pr_labels(
                                        step,
                                        std::slice::from_ref(&*peer),
                                        squads,
                                    );
                                }
                                if let Some(takeover) = &mut ask.takeover {
                                    goes_on = true;
                                    let queued =
                                        routes.get(&step.id).and_then(|route| route.queued_request);
                                    skipped.extend(takeover.lost_request(&peer, queued));
                                    note = Some(still_branch_here(
                                        note.as_deref(),
                                        takeover.assignment_note(&peer.name),
                                    ));
                                    task.prompt = format!(
                                        "Follow open pull request #{} from {}",
                                        takeover.pull.number, ask.branch
                                    );
                                } else {
                                    ask.reviewers = reviewers_for(
                                        step.reviewers.as_deref(),
                                        &ask.signoffs,
                                        &agent.id(),
                                        &fresh_recipients(agent, ctx),
                                    );
                                    skipped.extend(labels_warning(&ask.labels, &[&*peer]));
                                    task.prompt = format!(
                                        "Open a pull request from {}: {}",
                                        ask.branch, ask.title
                                    );
                                }
                                // Its prompt is the pull request's: no work context in it.
                                task.context.clear();
                                // Its review rounds act on comments from the GitHub account
                                // this boss's owner (and its model) answers with (#1213).
                                ask.requester_github = ctx
                                    .owner_profile
                                    .as_ref()
                                    .and_then(|profile| profile.reload().ok()?.github_user())
                                    .or_else(|| ctx.recipients.github.clone());
                                // The peer says who merges it, by the settings as saved now
                                // (#4620); `Merges` asks them again before it merges.
                                ask.boss_merges =
                                    ctx.owner_profile.as_ref().is_some_and(|profile| {
                                        super::merges::boss_merges_on(
                                            profile,
                                            ctx,
                                            plan,
                                            step,
                                            &peer,
                                            task.share.as_deref(),
                                        )
                                    });
                                if let Some(bump) = &ctx.release_bump {
                                    bump.leaves_ci_to_the_release(&mut ask);
                                }
                                // Cancelling CI on a conflicting head is this boss's setting.
                                ask.ci_cancel_off =
                                    ctx.owner_profile.as_ref().is_some_and(|profile| {
                                        profile.reload().is_ok_and(|profile| {
                                            profile.config.plan_cancel_ci_on_conflict_off
                                        })
                                    });
                                // So is asking Copilot to review, on its owner's own peers
                                // (#1282); an older peer ignores it, and the card says so.
                                ask.copilot_review =
                                    ctx.owner_profile.as_ref().is_some_and(|profile| {
                                        profile
                                            .reload()
                                            .is_ok_and(|profile| profile.config.copilot_review)
                                    });
                                skipped.extend(
                                    copilot_version_note(&peer).filter(|_| ask.copilot_review),
                                );
                                // A run tracked in Azure Boards: its pull request links the
                                // step's Task, else the run's work item (#1891); an older peer
                                // ignores it, and the card says so.
                                ask.work_item = ctx.issues.work_item(&step.id);
                                skipped.extend(
                                    work_item_version_note(&peer)
                                        .filter(|_| ask.work_item.is_some()),
                                );
                                // A plan that supersedes pull requests: its own names them
                                // (#2529); an older peer doesn't, and the card says so.
                                skipped.extend(supersedes_version_note(&peer).filter(|_| {
                                    ask.takeover.is_none() && !ask.supersedes.is_empty()
                                }));
                                // The description its plan wrote (#4643): an older peer
                                // ignores it, and what may hold Microsoft 365 content, or is
                                // about code no one knows the repository of, stays off the
                                // pull request.
                                if ask.takeover.is_none() {
                                    match pr_description(
                                        plan,
                                        original,
                                        &states,
                                        worked_in.as_ref(),
                                    ) {
                                        Ok(Some(section)) => {
                                            skipped.extend(section.note());
                                            if !section.text.is_empty() {
                                                skipped.extend(description_version_note(&peer));
                                                ask.description = Some(section.text);
                                            }
                                        }
                                        Ok(None) => {}
                                        Err(why) => skipped.push(why),
                                    }
                                }
                                if !skipped.is_empty() {
                                    let said: Vec<String> =
                                        note.take().into_iter().chain(skipped.clone()).collect();
                                    note = Some(said.join("; "));
                                }
                                task.title = Some(ask.title.clone());
                                // People are asked for approvals after the peers that
                                // approve for this boss, or never with approvers=none (#1128);
                                // a peer that only comments approves nothing (#1209).
                                let modes: Vec<crate::pulls::peer_approve::ApproveMode> = agent
                                    .review_peers()
                                    .into_iter()
                                    .flat_map(|(_, _, infos)| infos)
                                    .filter(|info| !info.comment_only)
                                    .map(|info| info.approve_mode())
                                    .collect();
                                ask.people = peer_approvals::people_ask(step.approvers, &modes);
                                task.pull_request = Some(Box::new(ask));
                                // Signed CI evidence also proves work that relied on CI (#2853).
                                let relied = sources_rely_on_ci(plan, original, &states);
                                task.record_pull_request_checks =
                                    record_pull_request_checks && plan.claims.is_empty() || relied;
                                // How long its CI took, for `checks: auto` to compare.
                                task.record_ci_times = ctx.chain.is_empty();
                            }
                            Err(e) => {
                                let state = StepState::failed(Some(peer.name), format!("{e:#}"));
                                on_update(&step.id, &state, None);
                                states.insert(step.id.clone(), state);
                                changed = true;
                                continue;
                            }
                        }
                    }
                    let origin = Origin {
                        run: ctx.run_id.clone(),
                        plan: ctx.plan,
                        step: Some(step.id.clone()),
                        task: None,
                        repair: None,
                    };
                    // What its prompt takes of the owner's knowledge: its peer keeps that only as
                    // its own owner approves (#1551), and each share is audited once it is sent.
                    let carried: Vec<_> = sent
                        .shared
                        .iter()
                        .filter(|(part, _)| task.prompt.contains(&part.kind.heading(&part.name)))
                        .cloned()
                        .collect();
                    task.shared = carried.iter().map(|(part, _)| part.sent()).collect();
                    let keep_work =
                        ctx.journal.is_some() || (ctx.owner_profile.is_some() && step.pr);
                    let sent_work = keep_work.then(|| (task.clone(), origin.clone()));
                    let pull_ask = task.pull_request.as_deref().cloned();
                    // It waits in its member's queue at its plan's priority and its place in
                    // line, which its member hears again when they change (#1839).
                    let rank = line.rank(&step.id);
                    let resend = super::own_peer::send_check(
                        plan, original, &peer.name, peer.id, ctx, &live,
                    );
                    let sending = agent.send_ranked_task(peer.id, task, Some(origin), rank, resend);
                    let delegation = match sending {
                        Ok(delegation) => delegation,
                        Err(error) if error.is::<PeerPaused>() => {
                            let text = pause_wait(&error).expect("paused peer");
                            wait_for_peer(&step.id, &mut states, text, &mut on_update);
                            continue;
                        }
                        Err(e) => {
                            let state = StepState::from_error(Some(peer.name), &e);
                            on_update(&step.id, &state, None);
                            states.insert(step.id.clone(), state);
                            changed = true;
                            continue;
                        }
                    };
                    line.sent(&step.id, delegation.task_id(), rank);
                    sent_task = Some(delegation.task_id());
                    shares.audit(ctx, &step.id, &peer.name, &peer.id, &carried);
                    if let Some(route) = routes.get_mut(&step.id) {
                        route.kept = None;
                        route.member = None;
                        route.queued_request = None;
                        // Never attach an already dispatched request to another attempt.
                        if let Some(pull) = &mut route.pull
                            && pull
                                .request
                                .round
                                .as_ref()
                                .is_some_and(|r| r.pending.is_some())
                        {
                            pull.request.round = None;
                        }
                    }
                    // What a move hands on with the pull request it follows (#1519).
                    if let Some(ask) = pull_ask {
                        let handover = moved_takeover(
                            agent,
                            plan,
                            step,
                            &states,
                            squads,
                            &peer.name,
                            None,
                            open_pulls.get(&step.id),
                            Some(&ask),
                            pull,
                            "",
                        );
                        keep_handover(&ctx.moves, &mut handovers, &step.id, handover);
                        pull_asks.insert(step.id.clone(), ask);
                    }
                    if let Some((task, origin)) = sent_work {
                        let sent = SentStep {
                            peer: peer.name.clone(),
                            peer_id: Some(peer.id.to_string()),
                            task_id: delegation.task_id(),
                            pr_note: note.clone().filter(|_| step.pr),
                            skipped: skipped.clone(),
                            merge_attempts: BTreeMap::new(),
                            reviewed_declines: BTreeMap::new(),
                            built_on: built_on.get(&step.id).cloned(),
                            repo: worked_in,
                            handed_on_by: peer_reviewing.handed_on_by(&step.id),
                            work: SentWork::Task {
                                task: Box::new(task),
                                origin: Some(origin),
                                handoff,
                            },
                        };
                        if let Some(journal) = &ctx.journal {
                            // Kept for a restart, it doesn't keep this agent from restarting
                            // while it waits on its peer (#1800).
                            agent.keep_through_restart(delegation.task_id());
                            (journal.0)(&step.id, &sent);
                        }
                        merges.watch(ctx, step, &sent);
                    }
                    let progress = ctx
                        .retro
                        .clone()
                        .reporting(step.id.clone(), progress_tx.clone());
                    let progress = ctx.ledger.watching(&step.id, progress);
                    // Its attempts' activity logs are kept as they come, with its peer (#2783).
                    let progress = ctx
                        .ledger
                        .activity()
                        .keeping(&step.id, &peer.name, progress);
                    // Its timeout counts from when its member says its task runs (#1629).
                    clock = StepClock::at_member(step.timeout);
                    let progress = clock.clone().reporting(progress);
                    let progress = ctx.retries.clone().hearing(step.id.clone(), progress);
                    let mut delegation = delegation.keeping_logs().timing_out(clock.ran_out());
                    // Held before it started there, its peer gives it back (#5226).
                    if !step.pr {
                        delegation = delegation.withdrawn_while_held(&ctx.pauses);
                    }
                    // Moved, a pull request step's peer hands on a round in progress (#1600).
                    let (hand_over, handing_over) = hand_over_channel(step);
                    // Started again there, another step's peer stops it first (#4360).
                    let work: Work = match handing_over {
                        Some(stop) if step.pr => {
                            let pauses = &ctx.pauses;
                            pausing_rounds(delegation, pauses, &step.id, &clock, progress, stop)
                        }
                        Some(stop) => Box::pin(delegation.stopping(stop).finish(progress)),
                        None => Box::pin(delegation.finish(progress)),
                    };
                    // Any step but a pull request or team step can be taken back while it
                    // waits on its peer: to move (a squad step held back, #977; a step
                    // moved by its owner or to its fallback, #1050).
                    let work: Work = if !step.pr && step.team.is_none() {
                        let (mover, moved) = tokio::sync::oneshot::channel();
                        let mut wait = MachineWait::new(mover);
                        wait.squad = matches!(step.target, Target::Squad(_));
                        machine_waits.insert(step.id.clone(), wait);
                        Box::pin(unless_moved(work, moved))
                    } else {
                        work
                    };
                    // Once it started there, its owner moving it stops it first (#1309).
                    let work: Work = if stops_to_move(step) {
                        let (stop, stopped) = tokio::sync::oneshot::channel();
                        stops.insert(step.id.clone(), stop);
                        Box::pin(unless_stopped(work, stopped, hand_over))
                    } else {
                        work
                    };
                    (peer.name, work)
                };
                // Its card says who moved it (#1309), why it moved, was handed on or is done
                // again, and why it went to this member when that needs saying.
                let route = routes.get_mut(&step.id);
                let moved_by = route.as_ref().and_then(|route| route.moved_by.clone());
                let handed = route.as_ref().and_then(|route| route.handoff.as_ref());
                let handed = handed.map(Handoff::note);
                let said = route
                    .and_then(|route| route.moved.take())
                    .map(|why| format!("moved here: {why}"))
                    .or(again);
                let more_time = timeout_resumes.note(&step.id);
                // Tried again now (#2962) or resumed (#4837), its timeout having cut it short.
                let tried_again = ctx.retries.note(&step.id);
                // Sent again after this agent restarted, its peer having stopped it (#1991).
                let restarted = restarts.note(&step.id);
                // On the code model now, having run out of time (#3830).
                let escalated = ctx.resume.escalated.get(&step.id);
                let parts: Vec<String> = [
                    escalated.map(|escalated| escalated.line(&step.id)),
                    moved_by,
                    handed,
                    tried_again,
                    more_time,
                    restarted,
                    said,
                    reason,
                    note.clone(),
                ]
                .into_iter()
                .flatten()
                .collect();
                let text = (!parts.is_empty()).then(|| parts.join("; "));
                if step.pr
                    && let Some(placement) = &text
                {
                    use crate::step_activity::{EventKind, RoundLog};
                    let mut log = RoundLog::new(Some("placement".into()), None);
                    log.push(EventKind::Placement, None, placement);
                    ctx.ledger.activity().saw(&step.id, Some(&peer_name), log);
                }
                match note {
                    Some(note) => notes.insert(step.id.clone(), note),
                    None => notes.remove(&step.id),
                };
                skips.insert(step.id.clone(), skipped);
                // A squad step sent to a member waits there until its model starts (#1286):
                // its card doesn't say it runs before.
                let squad = matches!(step.target, Target::Squad(_));
                let unstarted = squad && machine_waits.contains_key(&step.id);
                let state = StepState::Running {
                    peer: peer_name.clone(),
                    progress: sent_progress(text, &peer_name, unstarted),
                };
                on_update(&step.id, &state, None);
                states.insert(step.id.clone(), state);
                let id = step.id.clone();
                ctx.retro.started(&id, &peer_name);
                if goes_on {
                    ctx.ledger.placed_to_go_on(&id, &peer_name, sent_task);
                } else {
                    ctx.ledger.placed(&id, &peer_name, sent_task);
                }
                if let Some(task) = sent_task {
                    task_ids.insert(id.clone(), task);
                }
                let label = step.is_workiq().then(|| {
                    let run = ctx
                        .run_id
                        .as_deref()
                        .map_or_else(String::new, |run| format!(" of run {run}"));
                    agent.name_active_work(format!("step {id}{run}"))
                });
                // Pausing a step stops its work, but not a pull request's (its rounds wait)
                // nor Microsoft 365 changes being made (none is made again).
                let stoppable = !step.pr && step.applies_changes().is_none();
                clocks.insert(id.clone(), clock.clone());
                let taking = Taking::of(agent, ctx, step, sent_task, started);
                let work = within_pauses(clock, ctx.pauses.clone(), id.clone(), stoppable, work);
                let work = taking_left(taking, work);
                let agent = agent.clone();
                running.spawn(async move {
                    let _label = label;
                    let (result, section) = taken_in(agent, holds, work).await;
                    (id, peer_name, result, section)
                });
            }
        }
        ctx.retries.doing("placing its queued steps", None);
        // The branches its pull request steps are about to take now: a member holding one is
        // asked to upgrade when idle only once its step has taken it, as its task then keeps the
        // member busy (#2111).
        holder_waits.hold(about_to_take(plan, &states, &targets, squads, |id| {
            ctx.pauses.holds(id)
                || ctx.resume.pulls.contains_key(id)
                || routes.get(id).is_some_and(|route| route.pull.is_some())
        }));
        holder_waits.upgrades(awaiting_upgrade(plan, &states, &targets));
        // Its steps that wait for room keep their place in the boss's line; a step sent to a
        // member keeps when it began to wait until its model starts there, so its task waits
        // there at its place, and a squad step looks again while queued there. The others leave
        // the line (#1839).
        {
            let now = std::time::Instant::now();
            line.settle(|id| {
                machine_waits
                    .get(id)
                    .is_some_and(|wait| wait.may_shift() && wait.queued(now))
            });
            // Queued at their member, they move up one priority once they waited past the
            // limit, as those that wait here do.
            line.raise_queued();
        }
        let waiting = states
            .values()
            .any(|state| matches!(state, StepState::WaitingForPeer { .. }));
        // A paused plan, or one with a held step, goes on until its owner resumes it. One whose
        // step ended while a batch merged its pull request goes on until the batch says so, to
        // record the merge (#1878).
        let held = ctx.pauses.any()
            && states
                .values()
                .any(|state| matches!(state, StepState::Waiting));
        if running.is_empty() && !waiting && !held && !merges.recording() {
            // A step its owner asked to try again now meanwhile is taken first (#2962).
            if !ctx.retries.close_if_none_asked() {
                continue 'run;
            }
            break;
        }
        // A squad step held back on its member's machine for long moves, if another can run it.
        let now = std::time::Instant::now();
        for (id, wait) in machine_waits.iter_mut() {
            let (Some(step), Some(StepState::Running { peer, .. })) =
                (plan.steps.iter().find(|s| &s.id == id), states.get(id))
            else {
                continue;
            };
            let step = routed(plan, step, &targets, &states);
            if !matches!(step.target, Target::Squad(_)) || moving.contains_key(id) {
                continue;
            }
            if !wait.due(now) {
                continue;
            }
            let mut route = StepRoute {
                tried: routes.get(id).map(|r| r.tried.clone()).unwrap_or_default(),
                remake: routes.get(id).is_some_and(|r| r.remake),
                ..StepRoute::default()
            };
            route.tried.insert(peer.clone());
            // Only to a member on another machine with room: not under a floor nor at its task
            // budget, where it would wait again (#2266).
            let peers = agent.peers();
            let held = peers
                .iter()
                .find(|p| &p.name == peer)
                .and_then(|p| p.machine.as_ref())
                .map(|m| m.id.as_str());
            let elsewhere = pick_for_step(&step, &states, Some(&route), &history)
                .is_ok_and(|c| moves_off_machine(held, &c.peer, &peers));
            if elsewhere {
                wait.move_away();
            }
        }
        // A squad step queued at its member before its model starts moves (#1286): to a
        // member that can start it now, or when its member left the squad, or at once to one
        // that can run it when its member's connection dropped (#1943).
        let due: Vec<String> = machine_waits
            .iter_mut()
            .filter_map(|(id, wait)| {
                (!moving.contains_key(id) && wait.shift_due(now)).then(|| id.clone())
            })
            .collect();
        for id in &due {
            let (Some(step), Some(StepState::Running { peer, progress }), Some(wait)) = (
                plan.steps.iter().find(|s| &s.id == id),
                states.get(id),
                machine_waits.get_mut(id),
            ) else {
                continue;
            };
            let step = routed(plan, step, &targets, &states);
            let Target::Squad(squad) = &step.target else {
                continue;
            };
            let member =
                squads.is_any(squad) || squads.get(squad).is_some_and(|s| s.members.contains(peer));
            let queued = progress
                .as_ref()
                .filter(|_| wait.queued(now))
                .map(|progress| progress.text.clone());
            let peers = agent.peers();
            let lost = wait.lost && !peers.iter().any(|p| &p.name == peer);
            if member && queued.is_none() && !lost {
                continue;
            }
            let mut route = StepRoute {
                tried: routes.get(id).map(|r| r.tried.clone()).unwrap_or_default(),
                remake: routes.get(id).is_some_and(|r| r.remake),
                ..StepRoute::default()
            };
            route.tried.insert(peer.clone());
            // Queued there, it moves only to a member that can start it now, as a pull request
            // step's round does (#1670): squad placement picks among those, off the boss's
            // machine first (#1714), and never another member of the machine its member says
            // has no free slot in its task budget (#2266).
            let holder = peers.iter().find(|p| &p.name == peer);
            let queued = queued.as_deref().zip(holder).map(|(card, at)| (at, card));
            let left_out = match queued {
                Some((at, card)) if member => {
                    // Not a peer gone on purpose that is still closing its connection (#1309).
                    let members: Vec<&PeerInfo> = squads
                        .online(squad, &peers)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|p| agent.departure(&p.name).is_none())
                        .collect();
                    let maker = checked_work_maker(plan, &step, &states);
                    let full = FullMachine::of(at, card);
                    shift_left_out(
                        &step,
                        &members,
                        peer,
                        full.as_ref(),
                        maker,
                        |member, folder| own_tasks_in(agent, member.id, folder, ctx, id),
                        cant_take_up(ctx, &step, at),
                    )
                }
                _ => Vec::new(),
            };
            route
                .tried
                .extend(left_out.iter().map(|(member, _)| member.name.clone()));
            let next = pick_for_step(&step, &states, Some(&route), &history);
            let own = agent.machine_id();
            let why = match &next {
                // Its member's connection dropped: any member that can run it takes it.
                Ok(_) if lost && member => Some(LOST_BEFORE_START.to_owned()),
                _ => shift_reason(squad, member, queued, &next, own.as_deref(), &left_out),
            };
            // Queued there, it looks in the boss's line too (#1839): it moves to a member that
            // can start it now in its turn, after the steps ahead of it that would take it.
            if member && queued.is_some() {
                let to = next.as_ref().ok().filter(|_| why.is_some());
                let waits = line.look(&step, squads, &peers, to.map(|choice| &choice.peer));
                if to.is_some() && waits.is_some() {
                    continue;
                }
            }
            if let Some(why) = why
                && wait.take_back(why)
                && member
                && let Ok(choice) = &next
            {
                // It goes to the member picked, as a pull request step moved for its round does.
                routes.entry(id.clone()).or_default().member = Some(RoundMember {
                    squad: squad.clone(),
                    peer: choice.peer.name.clone(),
                    drained_from: None,
                    sign_in: None,
                });
            }
        }
        // A pull request step's round its peer can't start moves to a member of its squad that
        // can start it now, as Move to… moves it (#1670): that member takes its pull request
        // over, and the step stays one of its squad. While none can, its card says why. So does
        // one a failed sign-in stopped there (#4476), with what it changed.
        for (id, queued) in round_waits.due(now, |id| moving.contains_key(id)) {
            let (Some(planned), Some(StepState::Running { peer, .. })) =
                (plan.steps.iter().find(|s| s.id == id), states.get(&id))
            else {
                continue;
            };
            let peer = peer.clone();
            let peers: Vec<PeerInfo> = agent
                .peers()
                .into_iter()
                .filter(|p| agent.departure(&p.name).is_none())
                .collect();
            // The sign-in it waits for works again there: it goes on there now, with what it
            // changed (#4476). The peer is told again at the next look, if it still waits.
            if let Some((at_peer, at)) = queued.signed_in_again(&peer, &peers)
                && let Some(&task) = task_ids.get(&id)
            {
                agent.say_signed_in(at_peer, task, at);
                continue;
            }
            // Its owner moves it once this round ends (#1600): it goes where they said.
            if ctx.moves.after_of(&id).is_some() {
                continue;
            }
            let Some(squad) = round_squad(planned, targets.get(&id)).map(str::to_owned) else {
                // Pinned to its peer, it waits there for the sign-in (#4476).
                if let Some(note) = queued.pinned(&peer) {
                    show_stay(&id, note, &mut round_waits, &mut states, &mut on_update);
                }
                continue;
            };
            let load = peers.iter().find(|p| p.name == peer).and_then(|p| p.load);
            let held = queued.held(&peer, load);
            // What it takes over where it goes, as a move by its owner does (#1309).
            let before = routes
                .get(&id)
                .and_then(|route| route.pull.as_ref())
                .or_else(|| ctx.resume.pulls.get(&id))
                .or_else(|| handovers.get(&id));
            let takeover = |to: Option<&Target>, why: &str| {
                moved_takeover(
                    agent,
                    plan,
                    planned,
                    &states,
                    squads,
                    &peer,
                    to,
                    open_pulls.get(&id),
                    pull_asks.get(&id),
                    before,
                    why,
                )
            };
            let taken = match queued.bound() {
                Some(why) => Err(why.to_owned()),
                None => takeover(None, ""),
            };
            let decided = match taken {
                Err(why) => RoundMove::Stays(cant_move(&peer, &queued, &why)),
                Ok(pull) => {
                    let began = round_waits.began(&id);
                    let pull = with_untaken(pull, pull_asks.get(&id), began, &states[&id]);
                    let on_squad = Step {
                        target: Target::Squad(squad.clone()),
                        ..planned.clone()
                    };
                    // Squad placement picks among the members it may move to now: not one that
                    // can't start it now, nor another member of the machine its peer says has
                    // no free slot, nor, for a few minutes, one it moved off unless no other
                    // member can take its pull request over (#2266), nor one where its provider's
                    // sign-in failed (#4476).
                    let members = squads.online(&squad, &peers).unwrap_or_default();
                    let full = peers
                        .iter()
                        .find(|p| p.name == peer)
                        .and_then(|at| FullMachine::of(at, &queued.wait));
                    let left = round_waits.left(&id, now);
                    let blocked = round_left_out(
                        &on_squad,
                        &queued,
                        round_provider(&pull, &on_squad),
                        &members,
                        &peer,
                        full.as_ref(),
                        &left,
                        |member| pull.accepts_peer(&on_squad, member),
                        |member, folder| own_tasks_in(agent, member.id, folder, ctx, &id),
                    );
                    let mut route = StepRoute {
                        tried: routes.get(&id).map(|r| r.tried.clone()).unwrap_or_default(),
                        pull: Some(pull),
                        ..StepRoute::default()
                    };
                    route.tried.insert(peer.clone());
                    route
                        .tried
                        .extend(blocked.iter().map(|(name, _)| name.clone()));
                    let next = pick_for_step(&on_squad, &states, Some(&route), &history);
                    round_move(&squad, &peer, &queued, &held, &blocked, &next)
                }
            };
            let note = match decided {
                RoundMove::To { peer: member, why } => {
                    match takeover(Some(&Target::Peer(member.clone())), &why) {
                        Ok(pull) => {
                            let stop = Stop {
                                why: why.clone(),
                                pull: true,
                                again: None,
                            };
                            let stopped = stops.remove(&id).is_some_and(|to| to.send(stop).is_ok());
                            if stopped {
                                handing.insert(id.clone(), pull);
                                routes.entry(id.clone()).or_default().member = Some(RoundMember {
                                    squad: squad.clone(),
                                    peer: member,
                                    drained_from: None,
                                    sign_in: queued.sign_in.clone(),
                                });
                                routes.entry(id.clone()).or_default().queued_request =
                                    queued_request(&states[&id]);
                                moving.insert(id.clone(), (Target::Squad(squad), why, false));
                                round_waits.moved_off(&id, &peer, now);
                            }
                            continue;
                        }
                        Err(why) => cant_move(&peer, &queued, &why),
                    }
                }
                RoundMove::Stays(note) => note,
            };
            show_stay(&id, note, &mut round_waits, &mut states, &mut on_update);
        }
        // A pull request step on a squad whose peer waited past the round drain time to upgrade
        // goes to a member of its squad that pushes to its branch with the repository's own
        // account, as a round its peer can't start moves (#1670): that member takes its pull
        // request over, with what its round in progress kept and replied, and its peer can
        // upgrade between rounds (#2898).
        if round_drains.due(now) {
            let waits = agent.upgrade_waits_by_name();
            let due = drained(plan, &states, &targets, &waits);
            // A step whose rounds stayed but no longer go: its card stops saying why.
            for (id, note) in round_drains.lapsed(&due) {
                if let Some(StepState::Running {
                    progress: Some(progress),
                    ..
                }) = states.get_mut(&id)
                {
                    progress.text = unnoted(&progress.text, &note);
                    on_update(&id, &states[&id], None);
                }
            }
            for drained in due {
                let id = drained.id;
                if moving.contains_key(&id) || ctx.moves.after_of(&id).is_some() {
                    continue;
                }
                let Some(planned) = plan.steps.iter().find(|s| s.id == id) else {
                    continue;
                };
                let (peer, squad) = (drained.peer, drained.squad);
                let why = waited(&peer, &drained.wait, crate::runs::unix_now());
                let peers: Vec<PeerInfo> = agent
                    .peers()
                    .into_iter()
                    .filter(|p| agent.departure(&p.name).is_none())
                    .collect();
                let before = routes
                    .get(&id)
                    .and_then(|route| route.pull.as_ref())
                    .or_else(|| ctx.resume.pulls.get(&id))
                    .or_else(|| handovers.get(&id));
                let takeover = |to: Option<&Target>, why: &str| {
                    moved_takeover(
                        agent,
                        plan,
                        planned,
                        &states,
                        squads,
                        &peer,
                        to,
                        open_pulls.get(&id),
                        pull_asks.get(&id),
                        before,
                        why,
                    )
                };
                let decided = match takeover(None, "") {
                    Err(cant) => RoundMove::Stays(cant_hand_on(&peer, &why, &cant)),
                    Ok(pull) => {
                        let began = round_waits.began(&id);
                        let pull = with_untaken(pull, pull_asks.get(&id), began, &states[&id]);
                        let on_squad = Step {
                            target: Target::Squad(squad.clone()),
                            ..planned.clone()
                        };
                        let members = squads.online(&squad, &peers).unwrap_or_default();
                        let blocked = left_out(&on_squad, &members, &peer, &waits);
                        let mut route = StepRoute {
                            tried: routes.get(&id).map(|r| r.tried.clone()).unwrap_or_default(),
                            pull: Some(pull),
                            ..StepRoute::default()
                        };
                        route.tried.insert(peer.clone());
                        route
                            .tried
                            .extend(blocked.iter().map(|(name, _)| name.clone()));
                        let next = pick_for_step(&on_squad, &states, Some(&route), &history);
                        hand_on(&on_squad, &squad, &peer, &why, &blocked, &waits, &next)
                    }
                };
                let note = match decided {
                    RoundMove::To { peer: member, why } => {
                        match takeover(Some(&Target::Peer(member.clone())), &why) {
                            Ok(pull) => {
                                let stop = Stop {
                                    why: why.clone(),
                                    pull: true,
                                    again: None,
                                };
                                let stopped =
                                    stops.remove(&id).is_some_and(|to| to.send(stop).is_ok());
                                if stopped {
                                    handing.insert(id.clone(), pull);
                                    routes.entry(id.clone()).or_default().member =
                                        Some(RoundMember {
                                            squad: squad.clone(),
                                            peer: member,
                                            drained_from: Some(peer.clone()),
                                            sign_in: None,
                                        });
                                    routes.entry(id.clone()).or_default().queued_request =
                                        queued_request(&states[&id]);
                                    moving.insert(id.clone(), (Target::Squad(squad), why, false));
                                    round_drains.moved(&id);
                                }
                                continue;
                            }
                            Err(cant) => cant_hand_on(&peer, &why, &cant),
                        }
                    }
                    RoundMove::Stays(note) => note,
                };
                if let Some(before) = round_drains.stay(&id, note.clone())
                    && let Some(StepState::Running {
                        progress: Some(progress),
                        ..
                    }) = states.get_mut(&id)
                {
                    progress.text = noted(&progress.text, before.as_deref(), &note);
                    on_update(&id, &states[&id], None);
                }
            }
        }
        // A pinned step that waited on its peer for its `move-after=` goes to its fallback, and
        // one whose peer stayed away to its folder's squad if a member can run it (#1943).
        let mut fell_back = false;
        for (id, to, why) in pin_waits.due(plan, &away, &states, &targets, now, minute) {
            if moving.contains_key(&id) {
                continue;
            }
            if away.contains_key(&id) {
                let step = plan.steps.iter().find(|s| s.id == id).expect("known step");
                if !on_allowlist(step) {
                    continue;
                }
                let Some(route) = away_route(step, &to, &states, &history) else {
                    continue;
                };
                routes
                    .entry(id.clone())
                    .or_default()
                    .tried
                    .extend(route.tried);
            }
            if matches!(states[&id], StepState::Running { .. }) {
                let taken = machine_waits
                    .get_mut(&id)
                    .is_some_and(|wait| wait.take_back(why.clone()));
                if taken {
                    moving.insert(id.clone(), (to.clone(), why, false));
                    ctx.moves.move_step(&id, to);
                }
                continue;
            }
            routes.entry(id.clone()).or_default().moved = Some(why);
            upgrade_waits.remove(&id);
            targets.insert(id.clone(), to.clone());
            ctx.moves.move_step(&id, to);
            on_update(&id, &StepState::Waiting, None);
            states.insert(id, StepState::Waiting);
            fell_back = true;
        }
        if fell_back {
            continue 'run;
        }
        let machine_waiting = machine_waits.values().any(MachineWait::waiting)
            || machine_waits.values().any(MachineWait::may_shift)
            || line.queued_at_member()
            || round_waits.waiting();
        ctx.retries.doing("starting merges", None);
        for id in merges.start_ready(agent, ctx, plan, &states, &history) {
            if let Some(StepState::Running {
                progress: Some(progress),
                ..
            }) = states.get_mut(&id)
            {
                merges.show_note(&id, progress);
                on_update(&id, &states[&id], None);
            }
        }
        // Those that wait for a worker's review of their heads (#4770) have it asked for.
        for id in peer_reviewing.look(agent, ctx, plan, &mut states) {
            on_update(&id, &states[&id], None);
        }
        if !ctx.resume.pulls.is_empty() {
            merges::send_approved(&approvals, plan, &states);
        }
        // Each running step's card says how much of its timeout it has used (#1629), as its
        // clock goes. A ready pull request's clock leaves out the time every merge is held
        // (#2607), and its own wait for a worker's review (#4770).
        let frozen = clocks.values().any(StepClock::ready) && merges.frozen(ctx);
        for (id, clock) in clocks.iter() {
            clock.freeze(frozen || merges.waits_for_review(id));
            let Some(StepState::Running {
                progress: Some(progress),
                ..
            }) = states.get_mut(id)
            else {
                continue;
            };
            let used = clock.used();
            if progress
                .timeout
                .as_deref()
                .map(|it| (&it.text, it.merging_counts))
                != used.as_deref().map(|it| (&it.text, it.merging_counts))
            {
                progress.timeout = used;
                on_update(id, &states[id], None);
            }
        }
        // Each goes on from where it is if this agent restarts (#4360).
        kept_clocks.keep(ctx, &clocks, &task_ids);
        let ticking = clocks.values().any(StepClock::ticking);
        // A running pull request step looks now and then whether its peer waited past the round
        // drain time to upgrade (#2898).
        let pulls_running = plan
            .steps
            .iter()
            .any(|step| step.pr && matches!(states.get(&step.id), Some(StepState::Running { .. })));
        // What it took in is saved and what it started is done: while it waits, a restart
        // its owner asked for may go ahead, unless the restart would lose the run (#1800).
        if sections {
            section = None;
        }
        let free = section.is_none();
        ctx.retries.doing("waiting for its steps", None);
        let (woke, taken) = Box::pin(async {
            let woke = tokio::select! {
                biased;
                _ = ctx.cancellation.cancelled() => Woke::Stopped,
                () = interruption.wait() => Woke::Stopped,
                Ok(()) = pause_changes.changed() => Woke::Changed,
                Ok(()) = move_changes.changed() => Woke::Changed,
                Ok(()) = retry_changes.changed() => Woke::Changed,
                () = tokio::time::sleep(Duration::from_secs(1).min(minute)),
                    if waiting || machine_waiting || pin_waits.any() => Woke::Changed,
                () = tokio::time::sleep(ctx.clock_look.unwrap_or(CLOCK_LOOK)), if ticking => Woke::Changed,
                () = tokio::time::sleep(ROUND_DRAIN_LOOK), if pulls_running => Woke::Changed,
                // Queued pull requests watch for their turn.
                () = tokio::time::sleep(merge_queue::POLL),
                    if merges.polls() || peer_reviewing.polls() => Woke::Changed,
                joined = running.join_next(), if !running.is_empty() => Woke::Ended(joined),
                attempt = merges.jobs.join_next(), if !merges.jobs.is_empty() => {
                    Woke::Merged(attempt)
                }
                job = peer_reviewing.jobs.join_next(), if !peer_reviewing.jobs.is_empty() => {
                    Woke::Reviewed(job)
                }
                job = peer_approving.jobs.join_next(), if !peer_approving.jobs.is_empty() => {
                    Woke::Approved(job)
                }
                Some((id, progress)) = progress_rx.recv() => Woke::Progress(id, progress),
            };
            // What woke it is taken in, and what that starts is done, before a restart: at once
            // for what came to it, which a restart would lose; after a restart that waits for a
            // look its timers, a pause or a peer's progress asked for, which loses nothing.
            ctx.retries
                .doing("waiting for an upgrade or a restart of the boss", None);
            let taken = if !free {
                None
            } else if woke.came() {
                Some(agent.take_in().await)
            } else {
                Some(agent.run_section().await)
            };
            (woke, taken)
        })
        .await;
        section = section.or(taken);
        match woke {
            Woke::Stopped => break,
            Woke::Changed => {}
            Woke::Ended(joined) => {
                // The section its result came with ends once the run has taken it in.
                let Some(Ok((id, peer, result, _taken_in))) = joined else {
                    continue;
                };
                ctx.retries.doing("recording the result of", Some(&id));
                // Started again on its peer: what its old attempt answered changes nothing
                // (#4360).
                let result = match moving.get(&id) {
                    Some((_, why, _)) if starting_again.remove(&id).is_some() => {
                        let pull = plan.steps.iter().any(|step| step.id == id && step.pr);
                        ended_to_start_again(result, pull, why)
                    }
                    _ => result,
                };
                // What its model says of its work, before anything takes it as done (#4569).
                let (result, judged) = match plan.steps.iter().find(|step| step.id == id) {
                    Some(step) => {
                        let remade = holder_waits.remakes.work(&id).is_some();
                        let (result, judged) = answers::judge(step, remade, result);
                        if step.runs_model()
                            && let Ok(delivered) = &result
                        {
                            agent.accept_answer(delivered);
                        }
                        (result, judged)
                    }
                    None => (result, None),
                };
                // How its task ended, and who took it back from its peer to move it, if anyone
                // did, for the run's ledger (#2267).
                let taken = match moving.get(&id) {
                    Some((_, _, by_owner)) => Some(*by_owner),
                    None => machine_waits
                        .get(&id)
                        .filter(|wait| wait.taken())
                        .map(|_| false),
                };
                let approve = plan.steps.iter().any(|step| step.id == id && step.approve);
                let (end, reason) = ledger_end(agent, &peer, &result, taken, approve);
                if let Some(ms) = clocks.get(&id).and_then(StepClock::counted_ms) {
                    ctx.ledger.counted(&id, ms);
                }
                ctx.ledger.task_ended(&id, &peer, &result, end, reason);
                machine_waits.remove(&id);
                line.ended(&id);
                // Its task taken up again after this agent restarted (#1991).
                let rejoined = restarts.ended(&id);
                // What its peer said of it before its task ended, still on its way, comes after
                // this: none of it is what the step's next task says (#1670).
                let began = round_waits.began(&id);
                round_waits.ended(&id, progress_rx.len());
                round_drains.moved(&id);
                let clock = clocks.remove(&id);
                stops.remove(&id);
                // What its attempt did, kept if its timeout cut it short (#2962).
                let did = made.remove(&id);
                let task_id = task_ids.remove(&id);
                // Its task ended: a move hands on what its next task asks for (#1519).
                let sent_round = pull_asks
                    .remove(&id)
                    .and_then(|ask| ask.carried_round().cloned());
                let handover = handovers.remove(&id);
                ctx.moves.set_pull_refusal(&id, None);
                let handed = handing.remove(&id);
                // Taken back from its peer to move (#1050), or stopped there (#1309): it goes
                // there next.
                if let Some((to, mut why, by_owner)) = moving.remove(&id) {
                    targets.insert(id.clone(), to);
                    let stopped = result.as_ref().is_err_and(|e| e.is::<StepMoved>());
                    if stopped || result.as_ref().is_err_and(|e| e.is::<PeerGone>()) {
                        let round = result
                            .as_ref()
                            .err()
                            .and_then(|e| e.downcast_ref::<StepMoved>())
                            .and_then(|moved| moved.round.clone());
                        // Its round never began there: what it had changed before goes on
                        // (#4476).
                        let round = round_on(round, sent_round.as_ref(), began);
                        // Moved for a failed sign-in, it says what stayed behind (#4476).
                        let sign_in = routes
                            .get(&id)
                            .and_then(|route| route.member.as_ref())
                            .filter(|member| !by_owner && member.peer != peer)
                            .and_then(|member| member.sign_in.as_ref());
                        if let Some(kept) =
                            sign_in.and_then(|s| not_handed_on(&peer, s, round.as_deref()))
                        {
                            why = format!("{why}; {kept}");
                        }
                        ctx.retro.moved(&id);
                        notes.remove(&id);
                        if stopped {
                            merges.stop(agent, ctx, &id);
                            peer_reviewing.stop(&id);
                            peer_approving.stop(&id);
                            approval_news.ended(&id, None);
                            routes.entry(id.clone()).or_default().moved_by =
                                Some(format!("moved {why}"));
                        } else if by_owner {
                            // Taken back from the queue of the peer its owner moved it from:
                            // its card and result say who, from where and why (#1309).
                            routes.entry(id.clone()).or_default().moved_by =
                                Some(format!("moved {why}"));
                        } else {
                            routes.entry(id.clone()).or_default().moved = Some(why);
                        }
                        // A pull request step takes the open pull request it followed over
                        // where it goes, with the work its task carried (#1519), and a review or
                        // CI-fix round in progress goes on there with what it changed (#1600).
                        if let Some(mut handed) = handed {
                            handed.request.round = round;
                            routes.entry(id.clone()).or_default().pull = Some(handed);
                        }
                        on_update(&id, &StepState::Waiting, None);
                        states.insert(id, StepState::Waiting);
                        continue;
                    }
                }
                let original = plan.steps.iter().find(|s| s.id == id).expect("known step");
                let routed_step = routed(plan, original, &targets, &states);
                let step = &*routed_step;
                merges.stop(agent, ctx, &id);
                if step.pr && result.as_ref().is_ok_and(|delivered| delivered.ok) {
                    merges.landed(&id);
                    peer_reviewing.landed(ctx, &id);
                }
                peer_reviewing.stop(&id);
                peer_approving.stop(&id);
                approval_news.ended(&id, Some(&result));
                // Stopped by its owner: it starts again, alone, once resumed (#1035).
                if result.as_ref().is_err_and(|e| e.is::<StepStopped>()) {
                    ctx.retro.moved(&id);
                    on_update(&id, &StepState::Waiting, None);
                    states.insert(id, StepState::Waiting);
                    continue;
                }
                // Its timeout cancelled it while it merged its base branch in (#1943) or ran its
                // checks (#2004): it runs again once with more time, a pull request step on the
                // pull request it followed.
                if timeout_resumes
                    .resume(&id, clock.as_ref(), result.as_ref().err())
                    .is_some()
                {
                    ctx.retro.moved(&id);
                    if let Some(mut handover) = handover {
                        handover.request.why = timeout_resumes.note(&id).unwrap_or_default();
                        routes.entry(id.clone()).or_default().pull = Some(handover);
                    }
                    on_update(&id, &StepState::Waiting, None);
                    states.insert(id, StepState::Waiting);
                    continue;
                }
                // Its peer stopped it as one this agent no longer waited for, before its run
                // sent it again after a slow restart (#1991): a machine reason, not the step's
                // own failure. It goes again as new work, a pull request step on the pull
                // request it followed.
                if restarts.send_again(agent, ctx, &id, &peer, rejoined, &result) {
                    ctx.retro.moved(&id);
                    if let Some(mut handover) = handover {
                        handover.request.why = restarts.note(&id).unwrap_or_default();
                        routes.entry(id.clone()).or_default().pull = Some(handover);
                    }
                    on_update(&id, &StepState::Waiting, None);
                    states.insert(id, StepState::Waiting);
                    continue;
                }
                // Its provider refused the model when its session started (#1963): neither an
                // attempt nor the model's failure. Placement skips that peer for that model for
                // a while: a squad step goes to a member that can run it, one pinned with a
                // fallback to its squad at once, and one without waits for its peer, saying
                // why; with no member that can, it waits too. The same when its provider's
                // sign-in failed there (#4476), whatever the model: the work it did before goes
                // with it, and it isn't sent back there while that stands.
                if let Ok(Delivered {
                    model_refused: Some(refusal),
                    ..
                }) = &result
                {
                    let mut moved = Some(format!("{peer}: {}", refusal.summary()));
                    ctx.retro.moved(&id);
                    notes.remove(&id);
                    upgrade_waits.remove(&id);
                    if refusal.sign_in {
                        let route = routes.entry(id.clone()).or_default();
                        route.signed_out.insert(peer.clone());
                        if let Some(kept) = work_before_sign_out(agent, step, &peer, &result) {
                            route.kept = Some(kept);
                            if route.handoff.is_none() {
                                route.signed_out_handoff = true;
                                route.handoff = Some(Handoff {
                                    peer: peer.clone(),
                                    why: refusal.summary(),
                                });
                                moved = None;
                            }
                        }
                    }
                    let moves = match (&step.fallback, &step.target) {
                        (Some(fallback), Target::Peer(_)) => {
                            let to = Target::Squad(fallback.squad.clone());
                            targets.insert(id.clone(), to.clone());
                            ctx.moves.move_step(&id, to);
                            true
                        }
                        (_, target) => matches!(target, Target::Squad(_)),
                    };
                    if moves && moved.is_some() {
                        routes.entry(id.clone()).or_default().moved = moved;
                    }
                    on_update(&id, &StepState::Waiting, None);
                    states.insert(id, StepState::Waiting);
                    continue;
                }
                // Its peer refused it for its hourly limit for this agent (#2205): neither an
                // attempt nor a failure, even when the limit was lowered after this agent last
                // learned it, or the peer is too old to report it. Placement knows the limit
                // from the refusal now: a squad step goes to a member with room, and any other
                // step waits for a task to leave the peer's hour, saying so.
                // The same for one its peer refused for want of a PowerShell 7 for its model's
                // shell (#4895), which its load, sent before the refusal, says since.
                let pull = routes.get(&id).and_then(|route| route.pull.as_ref());
                let pull = pull.or_else(|| ctx.resume.pulls.get(&id));
                let asked_on = with_round_provider(plan, pull, step, &states);
                if quota_refused(&result) || shell_refused(agent, &asked_on, &peer, &result) {
                    ctx.retro.moved(&id);
                    notes.remove(&id);
                    upgrade_waits.remove(&id);
                    on_update(&id, &StepState::Waiting, None);
                    states.insert(id, StepState::Waiting);
                    continue;
                }
                ctx.retro.ended(step, &result, &ctx.work_log.labels(&id));
                let blocked = result
                    .as_ref()
                    .ok()
                    .filter(|delivered| delivered.refused && !step.approve)
                    .and_then(|delivered| {
                        PeerPaused::from_refusal(agent, &peer, &delivered.output)
                    });
                if matches!(step.target, Target::Peer(_))
                    && let Some(pause) = &blocked
                {
                    wait_for_peer(&id, &mut states, pause.waiting(), &mut on_update);
                    continue;
                }
                // Refused for a full queue: it waits here and goes when the queue has room.
                let queue_full = result
                    .as_ref()
                    .ok()
                    .filter(|delivered| delivered.refused)
                    .and_then(|delivered| queue_full_wait(&peer, &delivered.output));
                if matches!(step.target, Target::Peer(_))
                    && let Some(text) = &queue_full
                {
                    wait_for_peer(&id, &mut states, text.clone(), &mut on_update);
                    continue;
                }
                // Refused by a peer installing an upgrade: it waits for the peer to come back,
                // up to the grace of a lost connection, and is sent again (#1264).
                let upgrading = result.as_ref().is_ok_and(|delivered| {
                    delivered.refused && crate::agent::installing_upgrade(&delivered.output)
                });
                let upgrade_wait = if upgrading {
                    let grace = agent.step_task_grace();
                    let wait = upgrade_waits
                        .entry(id.clone())
                        .and_modify(|wait| {
                            if wait.peer != peer {
                                *wait = UpgradeWait::new(&peer, grace);
                            }
                        })
                        .or_insert_with(|| UpgradeWait::new(&peer, grace));
                    let release = agent
                        .peers()
                        .into_iter()
                        .find(|p| p.name == peer)
                        .and_then(|p| p.version);
                    wait.refused(release);
                    (!wait.over()).then(|| wait.waiting())
                } else {
                    upgrade_waits.remove(&id);
                    None
                };
                // Its peer stopped the round it follows its pull request with, to upgrade say:
                // the round goes on where the step goes, that peer once it is back among them,
                // with what it changed and the owner's request it waits for (#4476).
                let mut waits_there = false;
                if step.pr
                    && let Ok(delivered) = &result
                    && !delivered.ok
                    && (upgrading || delivered.round.is_some())
                    && let Some(mut handover) = handover
                    && let Some(round) =
                        round_on(delivered.round.clone(), sent_round.as_ref(), began)
                {
                    handover.request.round = Some(round);
                    handover.request.why = format!(
                        "{peer} stopped it{}",
                        if upgrading {
                            " to install a Proofkin upgrade"
                        } else {
                            ""
                        }
                    );
                    let route = routes.entry(id.clone()).or_default();
                    route.pull = Some(handover);
                    route.queued_request = queued_request(&states[&id]);
                    if upgrade_wait.is_some()
                        && let Target::Squad(squad) = &step.target
                        && let StepState::Running {
                            progress: Some(progress),
                            ..
                        } = &states[&id]
                        && let Some(sign_in) = progress.waits_for_sign_in()
                    {
                        waits_there = true;
                        route.member = Some(RoundMember {
                            squad: squad.clone(),
                            peer: peer.clone(),
                            drained_from: None,
                            sign_in: Some(sign_in.clone()),
                        });
                    }
                }
                if matches!(step.target, Target::Peer(_))
                    && let Some(text) = &upgrade_wait
                {
                    wait_for_peer(&id, &mut states, text.clone(), &mut on_update);
                    continue;
                }
                // A pinned step its peer refused, or whose peer left, goes to its fallback.
                if let (Some(fallback), Target::Peer(_)) = (&step.fallback, &step.target)
                    && let Some(why) = movable(&result)
                {
                    let to = Target::Squad(fallback.squad.clone());
                    ctx.retro.moved(&id);
                    notes.remove(&id);
                    routes.entry(id.clone()).or_default().moved = Some(format!("{peer}: {why}"));
                    // Its peer is gone on purpose: if no member can take it, it waits here for
                    // one (#1309).
                    if let Some(why) = gone_peer(agent, step, &peer) {
                        peer_gone.insert(id.clone(), why);
                    }
                    targets.insert(id.clone(), to.clone());
                    ctx.moves.move_step(&id, to);
                    on_update(&id, &StepState::Waiting, None);
                    states.insert(id, StepState::Waiting);
                    continue;
                }
                // A pinned step whose peer dropped and didn't come back goes to its folder's
                // squad, if a member can run it, rather than failing (#1943).
                if let (Some(fallback), Target::Peer(_), Err(error)) =
                    (away.get(&id), &step.target, &result)
                    && error.is::<PeerGone>()
                    && !targets.contains_key(&id)
                    && on_allowlist(step)
                    && let Some(route) = away_route(
                        step,
                        &Target::Squad(fallback.squad.clone()),
                        &states,
                        &history,
                    )
                {
                    let to = Target::Squad(fallback.squad.clone());
                    ctx.retro.moved(&id);
                    notes.remove(&id);
                    let entry = routes.entry(id.clone()).or_default();
                    entry.tried.extend(route.tried);
                    entry.moved = Some(format!("{peer}: {error:#}"));
                    upgrade_waits.remove(&id);
                    targets.insert(id.clone(), to.clone());
                    ctx.moves.move_step(&id, to);
                    on_update(&id, &StepState::Waiting, None);
                    states.insert(id, StepState::Waiting);
                    continue;
                }
                let handed = routes
                    .get(&id)
                    .is_some_and(|route| route.handoff.is_some() && !route.signed_out_handoff);
                if let Some(movement) = step_move(step, &result, handed).filter(|_| !waits_there) {
                    let route = routes.entry(id.clone()).or_default();
                    route.tried.insert(peer.clone());
                    if let StepMove::Stopped { result, .. } = &movement {
                        route.kept = Some(KeptWork {
                            by: maker_of(agent, &peer, result),
                            patch: result.patch.clone(),
                            labels: result
                                .evidence
                                .as_ref()
                                .map(evidence_labels)
                                .unwrap_or_default(),
                        });
                    }
                    let next = pick_for_step(step, &states, Some(route), &history);
                    // Every other member's folder is busy, or a check's only other members are
                    // kept off this machine: it waits here for one (#1286, #1671).
                    if next.is_ok() || next.as_ref().is_err_and(waits_for_member) {
                        match movement {
                            StepMove::Unstarted(why) => {
                                route.moved = Some(format!("{peer}: {why}"))
                            }
                            StepMove::Stopped { why, .. } => {
                                route.signed_out_handoff = false;
                                route.handoff = Some(Handoff {
                                    peer: peer.clone(),
                                    why: why.to_owned(),
                                });
                            }
                        }
                        ctx.retro.moved(&id);
                        upgrade_waits.remove(&id);
                        states.insert(id, StepState::Waiting);
                        continue;
                    }
                    route.kept = None;
                    if let Some(pause) = blocked {
                        // If there is no other member, this one may take it when available.
                        route.tried.remove(&peer);
                        wait_for_peer(&id, &mut states, pause.waiting(), &mut on_update);
                        continue;
                    }
                    if let Some(text) = queue_full {
                        // Likewise when its queue has room.
                        route.tried.remove(&peer);
                        wait_for_peer(&id, &mut states, text, &mut on_update);
                        continue;
                    }
                    if let Some(text) = upgrade_wait {
                        // And when it is back from its upgrade.
                        route.tried.remove(&peer);
                        wait_for_peer(&id, &mut states, text, &mut on_update);
                        continue;
                    }
                    // Its peer is gone on purpose and no other member can take it now: it
                    // waits here for one, saying why, rather than failing (#1309).
                    if let Some(why) = gone_peer(agent, step, &peer) {
                        route.tried.remove(&peer);
                        route.moved = Some(format!("{peer}: {why}"));
                        let text = gone_wait(&why, step, next.as_ref().err());
                        peer_gone.insert(id.clone(), why);
                        ctx.retro.moved(&id);
                        wait_for_peer(&id, &mut states, text, &mut on_update);
                        continue;
                    }
                }
                if let Some(text) = upgrade_wait {
                    wait_for_peer(&id, &mut states, text, &mut on_update);
                    continue;
                }
                // A pinned step whose peer was removed from the allowlist waits here for its
                // owner to move it, saying why, rather than failing (#1309).
                if matches!(step.target, Target::Peer(_))
                    && movable(&result).is_some()
                    && let Some(why) = gone_peer(agent, step, &peer)
                {
                    let text = gone_wait(&why, step, None);
                    peer_gone.insert(id.clone(), why);
                    ctx.retro.moved(&id);
                    wait_for_peer(&id, &mut states, text, &mut on_update);
                    continue;
                }
                // Its peer didn't come back from its upgrade in time: a machine stop.
                let gave_up = upgrade_waits
                    .remove(&id)
                    .filter(|_| upgrading)
                    .map(|wait| wait.gave_up());
                reworks.remove(&id);
                let state = match result {
                    Ok(delivered) if step.approve && changes_asked(&delivered).is_some() => {
                        let (by, note) = changes_asked(&delivered).unwrap_or_default();
                        let used = rounds.get(&id).copied().unwrap_or(0);
                        let allowed = step.changes.unwrap_or(DEFAULT_CHANGE_ROUNDS);
                        let redo = redoable(plan, step, &states);
                        if used < allowed && !redo.is_empty() {
                            // The work it is on is done again with their note, then they
                            // are asked again; its card says so meanwhile. A review's note
                            // goes to the step whose work it reviewed, then the review runs
                            // again.
                            let (fixers, again) = rework_targets(plan, step, redo, &states);
                            rounds.insert(id.clone(), used + 1);
                            asked.insert(id.clone(), note.clone());
                            // What the boss's delegated judgment sent it back for: the next
                            // sign-off leaves the same thing missing to its owner.
                            let kept = sent_back.entry(id.clone()).or_default();
                            if by == crate::signoff::DELEGATE {
                                for item in crate::signoff::sent_back_items(&note) {
                                    if !kept.contains(&item) {
                                        kept.push(item);
                                    }
                                }
                            }
                            let review = ReviewRound {
                                signoff: id.clone(),
                                steps: again.iter().map(|step| step.id.clone()).collect(),
                                note: note.lines().next().unwrap_or_default().to_owned(),
                                round: used + 1,
                                allowed,
                                sent_back: kept.clone(),
                                fix: false,
                            };
                            let waiting = if legacy_review_progress {
                                StepState::Running {
                                    peer: peer.clone(),
                                    progress: Some(Progress::new(
                                        Phase::Running,
                                        format!(
                                            "{by} asked for changes (round {} of {allowed}): {}; asks again once {} {} done again",
                                            review.round,
                                            crate::runs::one_line(&note),
                                            review.steps.join(", "),
                                            if again.len() == 1 { "is" } else { "are" }
                                        ),
                                    )),
                                }
                            } else {
                                StepState::Waiting
                            };
                            on_update(&id, &waiting, Some(&review));
                            for source in again {
                                let step_id = &source.id;
                                if fixers.iter().any(|f| f.id == source.id)
                                    && let StepState::Done { output, patch, .. } = &states[step_id]
                                {
                                    let labels = result_labels(&states[step_id]);
                                    let answer = source.is_workiq().then(|| output.clone());
                                    let rework = Rework {
                                        signoff: id.clone(),
                                        by: by.clone(),
                                        note: note.clone(),
                                        patch: patch.clone(),
                                        labels: labels.unwrap_or_default(),
                                        previous_answer: answer,
                                        found: Vec::new(),
                                        built_on: states[step_id].built_on().cloned(),
                                        made_by: states[step_id].makers(),
                                    };
                                    reworks.insert(step_id.clone(), rework);
                                }
                                on_update(step_id, &StepState::Waiting, Some(&review));
                                states.insert(step_id.clone(), StepState::Waiting);
                            }
                            states.insert(id, StepState::Waiting);
                            continue;
                        }
                        let mut state = StepState::from_delivered(peer, step, delivered);
                        if let StepState::Failed { error, .. } = &mut state {
                            error.push_str(&format!(
                                "\n\nIt allows no more rounds of changes (changes={allowed})."
                            ));
                        }
                        state
                    }
                    Ok(delivered) => match proposal_problem(plan, step, &delivered)
                        .or_else(|| releases::substituted(step, sent_releases.get(&id), &delivered))
                    {
                        Some(why) => StepState::failed(Some(peer), why),
                        None => StepState::from_delivered(peer, step, delivered),
                    },
                    Err(e) => {
                        let mut state = StepState::from_error(Some(peer), &e);
                        // Its timeout says what its last round had changed (#4664).
                        if let StepState::Failed { error, .. } = &mut state
                            && e.is::<super::TimedOut>()
                            && let Some(said) = clock.as_ref().and_then(StepClock::round_stop)
                        {
                            error.push_str(&format!("\n\n{said}."));
                        }
                        state
                    }
                };
                let state = gave_up.unwrap_or(state).judged_on(judged);
                // A review told to change nothing whose checks failed on the work it reviews
                // doesn't end the plan: that work is fixed with what it found, then the review
                // runs again, for at most FIX_ROUNDS rounds; then its owner chooses (#2531).
                let state = match review_fixes::fix_round(plan, step, &state, &states) {
                    Some(fix) if rounds.get(&id).copied().unwrap_or(0) < FIX_ROUNDS => {
                        let round = rounds.get(&id).copied().unwrap_or(0) + 1;
                        rounds.insert(id.clone(), round);
                        let review = ReviewRound {
                            signoff: id.clone(),
                            steps: fix.again.iter().map(|step| step.id.clone()).collect(),
                            note: format!("checks failed on the work: {}", fix.failed),
                            round,
                            allowed: FIX_ROUNDS,
                            sent_back: Vec::new(),
                            fix: true,
                        };
                        let waiting = if legacy_review_progress {
                            StepState::Running {
                                peer: fix.peer.clone(),
                                progress: Some(Progress::new(
                                    Phase::Running,
                                    format!(
                                        "{} failed on the work it reviews (fix round {round} of {FIX_ROUNDS}); reviews again once {} {} fixed",
                                        fix.failed,
                                        review.steps.join(", "),
                                        if review.steps.len() == 1 { "is" } else { "are" }
                                    ),
                                )),
                            }
                        } else {
                            StepState::Waiting
                        };
                        on_update(&id, &waiting, Some(&review));
                        let mut fixes: HashMap<String, Rework> = fix.reworks.into_iter().collect();
                        for source in fix.again {
                            let step_id = &source.id;
                            if let Some(rework) = fixes.remove(step_id) {
                                reworks.insert(step_id.clone(), rework);
                            }
                            on_update(step_id, &StepState::Waiting, Some(&review));
                            states.insert(step_id.clone(), StepState::Waiting);
                        }
                        states.insert(id, StepState::Waiting);
                        continue;
                    }
                    Some(_) => review_fixes::out_of_rounds(state),
                    None => state,
                };
                let note = notes.remove(&id);
                let handoff = routes.get(&id).and_then(|route| route.handoff.as_ref());
                let note = match (handoff, note) {
                    (Some(handoff), Some(note)) => Some(format!("{}; {note}", handoff.note())),
                    (Some(handoff), None) => Some(handoff.note()),
                    (None, note) => note,
                };
                // Its result says who moved it, from where and why (#1309).
                let moved_by = routes.get(&id).and_then(|route| route.moved_by.clone());
                let note = match (moved_by, note) {
                    (Some(moved), Some(note)) => Some(format!("{moved}; {note}")),
                    (moved, note) => moved.or(note),
                };
                // And that it ran again with more time (#1943, #2004).
                let note = match (timeout_resumes.note(&id), note) {
                    (Some(more), Some(note)) => Some(format!("{more}; {note}")),
                    (more, note) => more.or(note),
                };
                // And that its owner tried it again now (#2962), or what its resume went on from
                // (#4837).
                let note = match (ctx.retries.note(&id), note) {
                    (Some(again), Some(note)) => Some(format!("{again}; {note}")),
                    (again, note) => again.or(note),
                };
                // And that it was sent again after this agent restarted (#1991).
                let note = match (restarts.note(&id), note) {
                    (Some(again), Some(note)) => Some(format!("{again}; {note}")),
                    (again, note) => again.or(note),
                };
                // And that it was made again from its kept work (#2176).
                let made_again = holder_waits.remakes.note(&id);
                if made_again.is_some() {
                    targets.remove(&id);
                }
                let note = match (made_again, note) {
                    (Some(made), Some(note)) => Some(format!("{made}; {note}")),
                    (made, note) => made.or(note),
                };
                // And first, how it went on once it ran out of time (#3830).
                let escalated = ctx.resume.escalated.get(&id).map(|e| e.line(&id));
                let note = match (escalated, note) {
                    (Some(escalated), Some(note)) => Some(format!("{escalated}; {note}")),
                    (escalated, note) => escalated.or(note),
                };
                let state = state.noted(note);
                // Its result keeps what the work it started from was made on, for the fan-ins
                // after it (#2480).
                let state = state.built_on_with(built_on.get(&id).cloned());
                // And the repository it worked in, for a pull request's description (#4643).
                let state = state.worked_in(step_repos.get(&id).cloned().flatten());
                // And whose kept work it went on from, whose reviews open no merge of it (#4770).
                let state = state.with_handed_on_by(peer_reviewing.handed_on_by(&id));
                // Made again from its kept work, it ends as it did before unless it is done:
                // its pull request step fails, saying why (#2176).
                let (state, failed) = holder_waits.remakes.ended(&id, state);
                if let Some((pr, failed)) = failed {
                    on_update(&pr, &failed, None);
                    states.insert(pr, failed);
                }
                // A pull request step keeps the pull request it followed (#2468): the one its
                // peer last said, else the open one it took over.
                let state = if original.pr {
                    let taken = routes
                        .get(&id)
                        .and_then(|route| route.pull.as_ref())
                        .or_else(|| ctx.resume.pulls.get(&id))
                        .map(|taken| &taken.request.pull);
                    state.with_pull(open_pulls.get(&id).or(taken))
                } else {
                    state
                };
                // Its pull request merged: the boss closes the pull requests the plan
                // supersedes that are still open, in its repository (#2529).
                if original.pr
                    && !plan.supersedes.is_empty()
                    && let Some(profile) = &ctx.owner_profile
                    && let Some(pull) = state.finished_pull().filter(|pull| pull.merged)
                {
                    let continued = routes
                        .get(&id)
                        .and_then(|route| route.pull.as_ref())
                        .or_else(|| ctx.resume.pulls.get(&id));
                    let branch = pr_branch(plan, continued, original, &states);
                    if let Some(merged) = super::superseded::Merged::of(&pull.link(), branch) {
                        let numbers = super::superseded::in_repository(&plan.supersedes, &merged);
                        if !numbers.is_empty() {
                            let profile = profile.clone();
                            closing.spawn(async move {
                                let said =
                                    super::superseded::close_for(&profile, &merged, &numbers);
                                for line in said.await {
                                    eprintln!("supersedes: {line}");
                                }
                            });
                        }
                    }
                }
                // Its timeout cut it short after it made progress: what it made is kept, so its
                // owner can try it again now (#2962). The work its member handed on shows that
                // too, when its reports didn't (#4837).
                if let StepState::Failed {
                    peer: Some(peer),
                    error,
                    ..
                } = &state
                    && original.availability.is_none()
                    && let Some(timed_out) = super::TimedOut::of_error(error)
                {
                    let left = ctx.retries.take_left(&id);
                    // Its branch is told of, too, when it has only the work it was given.
                    let committed = left.patch.is_some() || left.no_patch.is_some();
                    if did.is_some() || committed || left.undone {
                        let did = did.unwrap_or_default();
                        let made = left.made || did.progressed();
                        let work = CutWork {
                            patch: left.patch.filter(|_| made),
                            no_patch: left.no_patch.filter(|_| made),
                            none_kept: left.none_kept,
                            undone: left.undone,
                            peer: peer.clone(),
                            task_id,
                            cut_at: Some(timed_out.timeout),
                            share: Some(left_work::folder_of(original).to_owned()),
                            input: built_on.get(&id).filter(|on| !on.is_empty()).cloned(),
                            ..did
                        };
                        if left.may_lack {
                            ctx.retries.given(&id, false);
                        }
                        ctx.retries.cut(&id, work);
                    }
                }
                on_update(&id, &state, None);
                states.insert(id, state);
                // A step ended: squads go by what its checks did, and by runs saved since.
                if learns {
                    if let Some(dir) = history_dir {
                        history.refresh(dir, crate::runs::unix_now());
                    }
                    history.with_run(&plan.steps, &states);
                }
            }
            Woke::Merged(attempt) => {
                ctx.retries.doing("recording a merge", None);
                if let Some(Ok(attempt)) = attempt
                    && let Some(id) = merges.complete(agent, ctx, &mut states, attempt)
                {
                    on_update(&id, &states[&id], None);
                }
            }
            Woke::Reviewed(job) => {
                ctx.retries.doing("recording a peer's review", None);
                if let Some(Ok(job)) = job
                    && let Some(id) = peer_reviewing.complete(agent, ctx, &mut states, job)
                {
                    if let Some(StepState::Running { peer, .. }) = states.get(&id)
                        && let Some(&task) = task_ids.get(&id)
                    {
                        peer_reviewing.tell(agent, &id, peer, task);
                    }
                    on_update(&id, &states[&id], None);
                }
            }
            Woke::Approved(job) => {
                ctx.retries.doing("recording a peer's approval", None);
                if let Some(Ok(job)) = job
                    && let Some(id) = peer_approving.complete(agent, ctx, &mut states, job)
                {
                    on_update(&id, &states[&id], None);
                }
            }
            Woke::Progress(id, mut progress) => {
                ctx.retries.doing("recording the progress of", Some(&id));
                // Its attempt's activity log is kept beside the run's record, never in its
                // state (#2783): as its delegation's reporter took it in, else here.
                if let Some(log) = progress.log.take() {
                    let peer = match states.get(&id) {
                        Some(StepState::Running { peer, .. }) => Some(peer.as_str()),
                        _ => None,
                    };
                    ctx.ledger.activity().saw(&id, peer, *log);
                }
                // A development fact goes to the run's lessons, never on the step's card.
                let own = progress
                    .lesson_fact
                    .as_ref()
                    .is_some_and(|fact| fact.trusted)
                    && reported_by_own(agent, ctx, states.get(&id));
                ctx.lessons.observe(&id, &mut progress, own);
                if let Some(wait) = machine_waits.get_mut(&id) {
                    wait.saw(&progress, std::time::Instant::now());
                }
                // Whether it waits in its member's queue, or its model started there (#1839).
                line.saw(&id, &progress);
                // A pull request step of a squad whose round waits on its peer may move (#1670),
                // and one pinned to its peer waits there for a sign-in (#4476): the waits count
                // every report the run takes in.
                round_waits.saw(&id, &progress);
                if let Some(StepState::Running { peer, .. }) = states.get(&id) {
                    // What its attempt did so far, kept if its timeout cuts it short (#2962).
                    if let Some(activity) = &progress.activity {
                        let did = made.entry(id.clone()).or_default();
                        did.peer.clone_from(peer);
                        did.edits = did.edits.max(activity.edits);
                        for file in &activity.files {
                            if !did.files.contains(file) {
                                did.files.push(file.clone());
                            }
                        }
                    }
                    // Queued at its member for its folder: the card says who uses it (#1286).
                    if let Some(folder) = queued_folder(&progress)
                        && let Some(info) = agent.peers().into_iter().find(|p| &p.name == peer)
                    {
                        let own = own_tasks_in(agent, info.id, folder, ctx, &id);
                        if let Some(card) = folder_queue_card(&progress, peer, &own) {
                            progress = card;
                        }
                    }
                    if let Some(handoff) = routes.get(&id).and_then(|route| route.handoff.as_ref())
                    {
                        progress.text = format!("{}; {}", handoff.note(), progress.text);
                    }
                    // Who moved it, from where and why, stays on its card (#1309).
                    if let Some(moved) = routes.get(&id).and_then(|route| route.moved_by.as_ref())
                        && !progress.text.starts_with(moved.as_str())
                    {
                        progress.text = format!("{moved}; {}", progress.text);
                    }
                    // The pull request it follows, to take over if it is moved (#1309): Move
                    // to… is told when it can't be (#1519).
                    if let Some(pull) = &progress.pull {
                        let before = open_pulls.insert(id.clone(), pull.clone());
                        let new = before.as_ref() != Some(pull);
                        if (new || ctx.moves.pull_refusal(&id).is_some())
                            && let Some(asked) = pull_asks.get(&id)
                            && let Some(step) = plan.steps.iter().find(|step| step.id == id)
                        {
                            let taken = routes
                                .get(&id)
                                .and_then(|route| route.pull.as_ref())
                                .or_else(|| ctx.resume.pulls.get(&id))
                                .or_else(|| handovers.get(&id));
                            let handover = moved_takeover(
                                agent,
                                plan,
                                step,
                                &states,
                                squads,
                                peer,
                                None,
                                Some(pull),
                                Some(asked),
                                taken,
                                "",
                            );
                            keep_handover(&ctx.moves, &mut handovers, &id, handover);
                        }
                    }
                    // Only this boss says these, anew with each report.
                    progress.warnings.clear();
                    // But for a skill its merge makes too large, which its agent measures (#5014).
                    (progress.warnings).extend(progress.skill_sizes.as_deref().map(str::to_owned));
                    if let Some(note) = notes.get_mut(&id)
                        && plan.steps.iter().any(|step| step.id == id && step.pr)
                    {
                        let taken = routes.get(&id).and_then(|route| route.pull.as_ref());
                        if let Some(pull) = taken.or_else(|| ctx.resume.pulls.get(&id)) {
                            let adopted = pull.request.note(peer);
                            if progress.text.contains(&adopted) {
                                *note = still_branch_here(Some(note), adopted);
                            }
                        }
                        // Once it follows the pull request, the reason it was sent here is
                        // history. Where its branch lives (#3938) and what its peer skipped are
                        // still relevant.
                        if progress.head.is_none() && progress.waiting.is_none() {
                            add_note(&mut progress.text, note);
                        }
                        let here = note.starts_with(BRANCH_HERE).then_some(BRANCH_HERE);
                        let skipped = skips.get(&id).into_iter().flatten();
                        for said in here.into_iter().chain(skipped.map(String::as_str)) {
                            add_note(&mut progress.text, said);
                            progress.warnings.push(said.to_owned());
                        }
                    }
                    merges.observe(&id, &progress);
                    merges.show_note(&id, &mut progress);
                    if let Some(step) = plan.steps.iter().find(|step| step.id == id) {
                        peer_reviewing.observe(agent, ctx, plan, &states, step, &mut progress);
                        if let Some(&task) = task_ids.get(&id) {
                            peer_reviewing.tell(agent, &id, peer, task);
                        }
                        peer_approving.observe(agent, ctx, plan, &states, step, &mut progress);
                        let branch = pull_asks.get(&id).map(|ask| ask.branch.as_str());
                        approval_news.observe(agent, ctx, plan, peer, step, branch, &progress);
                    }
                    // Where its owner moves it once this attempt or round ends (#1600).
                    if let Some(after) = ctx.moves.after_of(&id) {
                        progress.text = format!("{}; {}", progress.text, after.note());
                    }
                    // Why no other member of its squad can start the round that waits (#1670).
                    if let Some(note) = round_waits.stays(&id)
                        && !progress.text.contains(note)
                    {
                        progress.text = format!("{}; {note}", progress.text);
                    }
                    // Why its rounds stay on its peer, though it waited to upgrade (#2898).
                    if let Some(note) = round_drains.stays(&id)
                        && !progress.text.contains(note)
                    {
                        progress.text = format!("{}; {note}", progress.text);
                    }
                    if let Some(step) = plan.steps.iter().find(|step| step.id == id) {
                        let before = match states.get(&id) {
                            Some(StepState::Running {
                                progress: Some(before),
                                ..
                            }) => Some(before),
                            _ => None,
                        };
                        // What this agent says of the step itself, such as that its peer
                        // reconnects, keeps the checks its pull request left to CI (#3833).
                        if progress.opening_warning.is_none() {
                            progress.opening_warning =
                                before.and_then(|before| before.opening_warning.clone());
                        }
                        // And how many files its merge left conflicted (#3830).
                        progress.conflicts = progress
                            .conflicts
                            .or_else(|| before.and_then(|before| before.conflicts));
                        history.time(&mut progress, before, peer, step, merge_queue::now_ms());
                    }
                    // How much of its timeout it has used, once its task runs (#1629).
                    progress.timeout = clocks.get(&id).and_then(StepClock::used);
                    let state = StepState::Running {
                        peer: peer.clone(),
                        progress: Some(progress),
                    };
                    on_update(&id, &state, None);
                    states.insert(id, state);
                }
            }
        }
    }
    // Its owner can't try its steps again now once it no longer runs them (#2962).
    ctx.retries.close();
    // A step still made again from its kept work ends as it did before, that work kept for
    // another resume (#2176).
    for (id, before) in holder_waits.remakes.unfinished() {
        on_update(&id, &before, None);
        states.insert(id, before);
    }
    let cancelled_by = ctx.cancellation.0.borrow().clone();
    // Stopped with this agent, it goes on after its next start with the work it waits for.
    let stops_with_agent = cancelled_by.is_none() && (interruption.stopped() || agent.standby());
    if let Some(cancel) = cancelled_by {
        // Drop the outstanding delegations (sending TaskCancel or withdrawing sign-offs).
        // Results not yet taken by the runner cannot change the run after this point.
        running.shutdown().await;
        // Its steps say Cancelling… until each peer told to stop them answers (#2620).
        if let Some(run) = &ctx.run_id {
            agent.stops_confirmed(run, STOP_CONFIRM_WAIT).await;
        }
        for (id, state) in states.iter_mut() {
            if !state.finished() {
                let peer = match state {
                    StepState::Running { peer, .. } => Some(peer.clone()),
                    _ => None,
                };
                *state = StepState::Cancelled {
                    peer,
                    by: cancel.by.clone(),
                    why: cancel.why.clone(),
                };
                on_update(id, state, None);
            }
        }
    } else if stops_with_agent {
        running.shutdown().await;
        let stopped = agent.work_stopped();
        for (id, state) in states.iter_mut() {
            if !state.finished() {
                // This agent, not a chosen squad member, stopped the run.
                *state = StepState::from_error(None, &stopped);
                on_update(id, state, None);
            }
        }
    }
    // The work it waited for before the restart and never took up again goes (#1991).
    if !stops_with_agent {
        Restarts::let_go(agent, ctx, &sent_before);
    }
    merges.finish(agent, ctx).await;
    while closing.join_next().await.is_some() {}
    peer_reviewing.finish().await;
    peer_approving.finish().await;
    approval_news.finish();
    for (id, state) in states.iter() {
        if let StepState::Failed { error, .. } = state
            && !ctx.resume.finished.contains_key(id)
        {
            ctx.retro.unsent_failure(id, error);
        }
    }
    debug_assert!(states.values().all(StepState::finished));
    *states
}

/// The work in these branches, including every input to a fan-in on any member.
fn branch_work<'a>(plan: &'a Plan, mut todo: Vec<&'a Step>) -> BTreeSet<&'a str> {
    let mut held = BTreeSet::new();
    while let Some(step) = todo.pop() {
        if held.insert(step.id.as_str()) {
            todo.extend(
                step.apply
                    .iter()
                    .filter_map(|id| plan.steps.iter().find(|s| &s.id == id)),
            );
        }
    }
    held
}

/// Following `apply=` can reach work that `pr_sources` left out because it already shipped.
fn earlier_pr_work<'a>(plan: &'a Plan, step: &Step) -> BTreeSet<&'a str> {
    let before = ancestors(plan, &step.id);
    let sources = plan
        .steps
        .iter()
        .filter(|s| s.pr && before.contains(&s.id))
        .flat_map(|pr| pr_sources(plan, pr))
        .collect();
    branch_work(plan, sources)
}

/// A task's references can already include the issues of steps it applies.
fn unshipped_refs(
    issues: &crate::tracker::IssueRefs,
    shipped: &BTreeSet<&str>,
    mut refs: Vec<String>,
) -> Vec<String> {
    let mut seen: BTreeSet<_> = shipped
        .iter()
        .flat_map(|id| issues.get(id))
        .map(|r| r.to_ascii_lowercase())
        .collect();
    refs.retain(|r| seen.insert(r.to_ascii_lowercase()));
    refs
}

/// The host of the repository `repo` (`owner/repo`, or `host/owner/repo` off github.com).
fn host_of(repo: &str) -> &str {
    crate::plan::split_tracker_host(repo)
        .0
        .unwrap_or(crate::github::default_host())
}

/// The title of the issue a step works on, among the `texts` its task gets, for its commit and
/// pull request in `repo`, its folder's repository. A private repository's issue gives its title
/// to its own repository only (#4430): a folder that links none pushes nothing.
fn issue_subject(texts: &[super::IssueText], repo: Option<&str>) -> Option<String> {
    let issue = texts.iter().find(|text| text.works_on)?;
    let own = |repo: &str| {
        let slug = crate::plan::split_tracker_host(repo).1;
        host_of(repo).eq_ignore_ascii_case(&issue.host)
            && (issue.issue.rsplit_once('#')).is_some_and(|(own, _)| own.eq_ignore_ascii_case(slug))
    };
    if !issue.public && !repo.is_none_or(own) {
        return None;
    }
    crate::tracker::issue_title(&issue.text).map(crate::llm::title_of)
}

/// The worker also closes the issues in the branch's `Refs:` trailers, so keep already
/// shipped work out of those too, and any on another host than `repo`, the folder's repository:
/// there, they name other issues.
fn commit_issues(
    plan: &Plan,
    step: &Step,
    repo: Option<&str>,
    issues: &crate::tracker::IssueRefs,
) -> Vec<String> {
    if repo.is_some_and(|repo| !issues.named_on(host_of(repo))) {
        return Vec::new();
    }
    let refs = issues.get(&step.id);
    if step.apply.is_empty() || refs.is_empty() {
        return refs;
    }
    unshipped_refs(issues, &earlier_pr_work(plan, step), refs)
}

/// The issues the task of pull request step `step` carries (see [`RunContext::issues`]), as
/// they are when it is sent: its own, then those of the work it opens, each step in its folder
/// whose commit `peer` made (see [`pr_ask`]). That work's commits reference the step issues
/// made before its tasks were sent; its pull request closes those made after too (#1695).
/// Then the issue each step whose work it holds names with `issue=` (#2561): those steps,
/// and each step their `apply=` reaches, as a fan-in's that other members did, when the run's
/// tracking gave that step none (an untracked run). `#N` is an issue of the plan's tracker,
/// else of the folder's repository on `peer` (`repo`), unless `places`, which has the
/// repositories the plan's references name, says another. Each step is looked up at send time,
/// so issues made later are included too (#3611). GitHub reads `owner/repo#N` on the pull
/// request's own host, so an issue on another isn't among them (#4430): it would close the one
/// of that name and number there.
pub(crate) fn pr_task_issues(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    peer: &str,
    repo: Option<&str>,
    issues: &crate::tracker::IssueRefs,
    places: Option<&crate::tracker::IssuePlaces>,
) -> Vec<String> {
    let here = repo.map(host_of);
    if here.is_some_and(|here| !issues.named_on(here)) {
        return Vec::new();
    }
    let sources: Vec<_> = pr_sources(plan, step)
        .into_iter()
        .filter(|s| pr_commit(states.get(&s.id), peer).is_some())
        .collect();
    let direct: BTreeSet<_> = sources.iter().map(|s| s.id.as_str()).collect();
    let held = branch_work(plan, sources);
    let shipped = earlier_pr_work(plan, step);
    // The repository a bare `#N` is in, as `owner/repo`.
    let local = plan
        .tracking_repo()
        .or_else(|| {
            repo.map(|repo| {
                // `host/owner/repo` off github.com.
                repo.split_once('/')
                    .filter(|(_, rest)| rest.contains('/'))
                    .map_or(repo, |(_, rest)| rest)
            })
        })
        .filter(|repo| repo.contains('/'));
    // Keep the branch references first, then fill in missing issues in plan order.
    let mut carried = Vec::new();
    let mut remaining = Vec::new();
    let work = plan
        .steps
        .iter()
        .filter(|s| held.contains(s.id.as_str()) && !shipped.contains(s.id.as_str()));
    for source in std::iter::once(step).chain(work) {
        let refs = issues.get(&source.id);
        if refs.is_empty() {
            let place = places.and_then(|places| places.named(&source.id));
            if let Some(named) = &source.issue
                && !places.is_some_and(|places| places.unknown(&source.id))
                && let Some(repo) = place.map(|p| p.slug.as_str()).or(named.repo()).or(local)
                && place
                    .map(|p| p.host.as_str())
                    .or(named.host())
                    .or(plan.tracking_host())
                    .zip(here)
                    .is_none_or(|(host, here)| host.eq_ignore_ascii_case(here))
                && !plan
                    .run_issue()
                    .is_some_and(|run| run.same(named, local, plan.tracking_host()))
            {
                let issue = format!("{repo}#{}", named.number());
                if crate::tracker::valid_ref(&issue) {
                    remaining.push(issue);
                }
            }
        } else if source.pr || direct.contains(source.id.as_str()) {
            carried.extend(refs);
        } else {
            remaining.extend(refs);
        }
    }
    carried.extend(remaining);
    unshipped_refs(issues, &shipped, carried)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Choice;
    use crate::plan::testing::{boss_with, checked_peers};

    /// A pinned step with a fallback waits on its peer (queued for a free slot, or for the
    /// peer to resume) for its `move-after=` minutes, then moves to its squad, saying why.
    /// Once its peer works on it the clock stops, and a step already moved doesn't count.
    #[test]
    fn a_pinned_step_with_a_fallback_moves_to_its_squad_after_move_after_minutes() {
        let plan =
            Plan::parse("build @w1:app or #devboxes move-after=5 Build it\nother @w1:app Do it")
                .unwrap();
        let minute = Duration::from_secs(60);
        let start = std::time::Instant::now();
        let running = |phase: Phase, text: &str| StepState::Running {
            peer: "w1".into(),
            progress: Some(Progress::new(phase, text)),
        };
        let mut states = BTreeMap::from([
            (
                "build".to_owned(),
                running(Phase::Queued, "waiting for a slot"),
            ),
            (
                "other".to_owned(),
                running(Phase::Queued, "waiting for a slot"),
            ),
        ]);
        let mut waits = PinWaits::default();
        let none = Moves::new();
        let no_away = HashMap::new();
        assert!(
            waits
                .due(&plan, &no_away, &states, &none, start, minute)
                .is_empty()
        );
        assert!(waits.any(), "its clock runs");
        let almost = start + 5 * minute - Duration::from_secs(1);
        assert!(
            waits
                .due(&plan, &no_away, &states, &none, almost, minute)
                .is_empty()
        );
        // Its peer starts on it: the clock stops, and starts again when it waits once more.
        states.insert("build".into(), running(Phase::Running, "working"));
        assert!(
            waits
                .due(&plan, &no_away, &states, &none, almost, minute)
                .is_empty()
        );
        assert!(!waits.any(), "a step without a fallback has no clock");
        let again = start + 6 * minute;
        states.insert(
            "build".into(),
            StepState::WaitingForPeer {
                progress: Progress::new(Phase::PeerPaused, "w1 is paused"),
            },
        );
        assert!(
            waits
                .due(&plan, &no_away, &states, &none, again, minute)
                .is_empty()
        );
        let late = again + 5 * minute - Duration::from_secs(1);
        assert!(
            waits
                .due(&plan, &no_away, &states, &none, late, minute)
                .is_empty()
        );
        let moved = Moves::from([("build".to_owned(), Target::Squad("devboxes".into()))]);
        assert!(
            waits
                .due(&plan, &no_away, &states, &moved, again + 5 * minute, minute)
                .is_empty(),
            "a step already moved doesn't move again"
        );
        assert!(
            waits
                .due(&plan, &no_away, &states, &none, again, minute)
                .is_empty()
        );
        assert_eq!(
            waits.due(&plan, &no_away, &states, &none, again + 5 * minute, minute),
            [(
                "build".to_owned(),
                Target::Squad("devboxes".into()),
                "it waited 5 minutes on w1: w1 is paused".to_owned(),
            )]
        );

        // Changing from a slot wait to an upgrade wait keeps the same move-after clock.
        states.insert("build".into(), running(Phase::Queued, "waiting for a slot"));
        assert!(
            waits
                .due(&plan, &no_away, &states, &none, start, minute)
                .is_empty()
        );
        wait_for_upgrade(
            "build",
            &mut states,
            "waits for w1 to upgrade".into(),
            &mut |_, _, _| {},
        );
        assert!(
            waits
                .due(&plan, &no_away, &states, &none, almost, minute)
                .is_empty()
        );
        assert_eq!(
            waits.due(&plan, &no_away, &states, &none, start + 5 * minute, minute),
            [(
                "build".to_owned(),
                Target::Squad("devboxes".into()),
                "it waited 5 minutes on w1: waits for w1 to upgrade".to_owned(),
            )]
        );
    }

    /// Issue #1943: a step pinned to a peer with no fallback of its own waits on its peer while
    /// it is away (not connected, paused or reconnecting) for its grace (10 minutes unless it
    /// says), then moves to its folder's squad, saying why; while its peer is only busy it
    /// waits there. A `pin=strict` step has no clock at all.
    #[test]
    fn a_pinned_step_whose_peer_stays_away_moves_to_its_squad_after_its_grace() {
        let plan = Plan::parse(
            "build @w1:app Build it\nstrict @w1:app pin=strict Do it\ntest #devs:app Test it",
        )
        .unwrap();
        let away = super::super::away::fallbacks(&plan, |_| None);
        assert_eq!(away.keys().collect::<Vec<_>>(), ["build"]);
        let minute = Duration::from_secs(60);
        let start = std::time::Instant::now();
        let gone = StepState::WaitingForPeer {
            progress: Progress::new(Phase::PeerPaused, "w1 is not connected"),
        };
        let mut states = BTreeMap::from([
            ("build".to_owned(), gone.clone()),
            ("strict".to_owned(), gone.clone()),
            ("test".to_owned(), StepState::Waiting),
        ]);
        let mut waits = PinWaits::default();
        let none = Moves::new();
        assert!(
            waits
                .due(&plan, &away, &states, &none, start, minute)
                .is_empty()
        );
        let grace = start + 10 * minute;
        // Its peer came back, busy: a wait for a free slot stops the clock.
        states.insert(
            "build".into(),
            StepState::Running {
                peer: "w1".into(),
                progress: Some(Progress::new(Phase::Queued, "waiting for a slot")),
            },
        );
        assert!(
            waits
                .due(&plan, &away, &states, &none, grace, minute)
                .is_empty()
        );
        assert!(
            !waits.any(),
            "neither a busy peer nor pin=strict starts a clock"
        );
        // It dropped again before the step started: the clock starts again.
        states.insert(
            "build".into(),
            StepState::Running {
                peer: "w1".into(),
                progress: Some(Progress::new(Phase::Reconnecting, "w1 dropped")),
            },
        );
        assert!(
            waits
                .due(&plan, &away, &states, &none, grace, minute)
                .is_empty()
        );
        let almost = grace + 10 * minute - Duration::from_secs(1);
        assert!(
            waits
                .due(&plan, &away, &states, &none, almost, minute)
                .is_empty()
        );
        assert_eq!(
            waits.due(&plan, &away, &states, &none, grace + 10 * minute, minute),
            [(
                "build".to_owned(),
                Target::Squad("devs".into()),
                "w1 stayed away for 10 minutes, so it moved to #devs: w1 dropped".to_owned(),
            )]
        );
    }

    /// Issue #4163: a step pinned to a peer with no fallback of its own, whose peer went away to
    /// restart onto its upgrade and didn't come back within the grace, moves to its folder's
    /// squad `move-after=` minutes after the peer went away: at once when they are over by
    /// then, else once they are. While it waits for the upgrade, it never moves.
    #[tokio::test]
    async fn a_pinned_steps_move_after_counts_from_when_its_upgrading_peer_went_away() {
        let minute = Duration::from_secs(60);
        for (move_after, moves_at) in [("", 15), (" move-after=20", 20)] {
            let plan = Plan::parse(&format!(
                "build @w1:app{move_after} Build it\ntest #devs:app Test it"
            ))
            .unwrap();
            let away = super::super::away::fallbacks(&plan, |_| None);
            let mut states = BTreeMap::from([
                ("build".to_owned(), StepState::Waiting),
                ("test".to_owned(), StepState::Waiting),
            ]);
            let mut aways = UpgradeAways::default();
            let mut waits = PinWaits::default();
            let due = |waits: &mut PinWaits, states: &BTreeMap<String, StepState>, at| {
                let moved = waits.due(&plan, &away, states, &Moves::new(), at, minute);
                moved
                    .into_iter()
                    .map(|(id, to, _)| (id, to))
                    .collect::<Vec<_>>()
            };
            let none: Vec<(String, Target)> = Vec::new();
            let text = "waits for w1 to upgrade".into();
            wait_for_upgrade("build", &mut states, text, &mut |_, _, _| {});
            assert!(aways.waits("build", "w1", 15 * minute));
            let left = aways.0["build"].refused;
            let grace = left + 15 * minute;
            let almost = grace - Duration::from_secs(1);
            assert_eq!(due(&mut waits, &states, almost), none);

            waits.count_grace("build", &mut aways);
            let text = "w1 is not connected".into();
            wait_for_peer("build", &mut states, text, &mut |_, _, _| {});
            let moves = left + moves_at * minute;
            if moves > grace {
                let almost = moves - Duration::from_secs(1);
                assert_eq!(due(&mut waits, &states, almost), none);
            }
            let squad = Target::Squad("devs".into());
            assert_eq!(
                due(&mut waits, &states, moves),
                [("build".to_owned(), squad)]
            );
        }
    }

    /// A squad step waiting on its member's machine (memory, disk, processors or the task
    /// budget) for 30 minutes is taken back so it moves, as from a peer that is gone; a wait
    /// for the agent's own slots doesn't count, and one that ends starts the clock again.
    /// While no other member can take it, it looks again at most once a minute.
    #[tokio::test]
    async fn a_squad_step_held_back_on_its_machine_for_long_moves_to_another_member() {
        let start = std::time::Instant::now();
        let (mover, moved) = tokio::sync::oneshot::channel();
        let mut wait = MachineWait::new(mover);
        let queued = |text: &str| Progress::new(Phase::Queued, text);
        wait.saw(&queued("waiting for a slot"), start);
        assert!(!wait.waiting());
        let memory = "waiting for memory: 1.4 GiB available, the floor is 2 GiB";
        wait.saw(&queued(memory), start);
        assert!(wait.waiting());
        let almost = start + RESOURCE_WAIT_MOVE - Duration::from_secs(1);
        assert!(!wait.due(almost));
        wait.saw(&Progress::new(Phase::Running, "working"), almost);
        assert!(!wait.waiting());

        let budget = "waiting for a free slot on this machine: 3 of 3 in use";
        let again = almost + Duration::from_secs(5);
        wait.saw(&queued(budget), again);
        let long = again + RESOURCE_WAIT_MOVE;
        assert!(!wait.due(long - Duration::from_secs(1)));
        assert!(wait.due(long));
        assert!(!wait.due(long + Duration::from_secs(30)));
        assert!(wait.due(long + Duration::from_secs(60)));
        assert!(wait.move_away());
        assert!(!wait.waiting());

        let work: Work = Box::pin(std::future::pending::<Result<Delivered>>());
        let result = unless_moved(work, moved).await;
        assert_eq!(
            movable(&result).as_deref(),
            Some(
                "it waited 30 minutes for its machine: waiting for a free slot on this machine: 3 of 3 in use"
            )
        );
    }

    /// Issue #1286: a squad step queued at its member, whose model hasn't started there,
    /// moves before it does: to a member that can start it now, or when its member left the
    /// squad. It stays while no member can start it now, and a step whose model started
    /// doesn't move.
    #[tokio::test]
    async fn a_queued_squad_step_moves_before_its_model_starts() {
        use crate::agent::PeerLoad;
        let start = std::time::Instant::now();
        let (mover, moved) = tokio::sync::oneshot::channel();
        let mut wait = MachineWait::new(mover);
        wait.squad = true;
        let card =
            "waiting for worker3's proofkin folder: plan 402's build is using it (next in line)";
        let queued = Progress {
            waiting: Some(Waiting::Folder),
            ..Progress::new(Phase::Queued, card)
        };
        wait.saw(&queued, start);
        assert!(wait.shift_due(start));
        let soon = start + Duration::from_secs(1);
        assert!(!wait.shift_due(soon), "it looks every few seconds");
        assert!(!wait.queued(soon), "it may start in a moment");
        let later = start + SHIFT_LOOK;
        assert!(wait.queued(later) && wait.shift_due(later));

        let mut free = checked_peers(&["w2"]).remove(0);
        free.load = Some(PeerLoad {
            slots: 2,
            ..Default::default()
        });
        let mut full = free.clone();
        full.load = Some(PeerLoad {
            running: 2,
            slots: 2,
            ..Default::default()
        });
        let to = |peer: &PeerInfo| -> Result<Choice> {
            Ok(Choice {
                peer: peer.clone(),
                note: None,
                why: None,
            })
        };
        let waits = FolderWait("waiting for a free proofkin folder on #devboxes (6 busy)".into());
        let none: Result<Choice> = Err(waits.into());
        let holder = checked_peers(&["worker3"]).remove(0);
        let at = Some((&holder, card));
        let why = shift_reason("devboxes", true, at, &to(&free), None, &[]).unwrap();
        assert_eq!(why, format!("{card}; w2 can start it now"));
        assert_eq!(
            shift_reason("devboxes", true, at, &to(&full), None, &[]),
            None
        );
        assert_eq!(shift_reason("devboxes", true, at, &none, None, &[]), None);
        assert_eq!(
            shift_reason("devboxes", true, None, &to(&free), None, &[]),
            None,
            "not queued there"
        );
        for next in [&to(&full), &none] {
            assert_eq!(
                shift_reason("devboxes", false, None, next, None, &[]).as_deref(),
                Some("it left #devboxes")
            );
        }

        assert!(wait.take_back(why.clone()));
        let work: Work = Box::pin(std::future::pending::<Result<Delivered>>());
        let result = unless_moved(work, moved).await;
        assert_eq!(movable(&result), Some(why));

        let (mover, _moved) = tokio::sync::oneshot::channel();
        let mut started = MachineWait::new(mover);
        started.squad = true;
        started.saw(&queued, start);
        started.saw(&Progress::new(Phase::Running, "working"), later);
        let after = later + SHIFT_LOOK;
        assert!(!started.queued(after) && !started.shift_due(after));
        assert!(!started.take_back("it left #devboxes".into()));
    }

    /// Issue #1714: a squad step its member queued behind other work, for a free slot of the
    /// member's own or in its machine's task budget, looks every few seconds for a member that
    /// can start it now, as one queued for its folder does (#1286); one held back for its
    /// machine's memory, disk or processors waits for them first ([`RESOURCE_WAIT_MOVE`]). A
    /// step pinned to a peer never moves this way: it waits there, its fallback squad taking it
    /// after its `move-after=` (#1050).
    #[test]
    fn a_squad_step_queued_behind_other_work_looks_for_a_member_that_can_start_it_now() {
        let start = std::time::Instant::now();
        let later = start + SHIFT_LOOK;
        let queued = |text: &str| Progress::new(Phase::Queued, text);
        let wait_on = |squad: bool, text: &str| {
            let (mover, _moved) = tokio::sync::oneshot::channel();
            let mut wait = MachineWait::new(mover);
            wait.squad = squad;
            wait.saw(&queued(text), start);
            wait
        };
        for text in [
            "waiting for a free slot on worker3 (next in line)",
            "waiting for a free slot on this machine: 3 of 3 in use (1 task ahead)",
        ] {
            let mut wait = wait_on(true, text);
            assert!(wait.queued(later) && wait.shift_due(later), "{text}");
        }
        let memory = "waiting for memory: 1.4 GiB available, the floor is 2 GiB (next in line)";
        let wait = wait_on(true, memory);
        assert!(!wait.queued(later) && wait.waiting());

        let mut pinned = wait_on(false, "waiting for a free slot on worker3 (next in line)");
        assert!(!pinned.shift_due(later));
    }

    /// Issue #1286: until its model starts, a squad step sent to a member doesn't count as
    /// running: its card and `progress` say what it waits for. Queued there for its folder,
    /// it names the member's folder and who uses it, in place of the member's words.
    #[test]
    fn until_its_model_starts_a_squad_steps_card_says_what_it_waits_for() {
        let sent = sent_progress(None, "worker3", true).unwrap();
        assert_eq!(
            (sent.phase, sent.text.as_str()),
            (Phase::Queued, "sent to worker3: waiting for it to start")
        );
        let moved = "moved here: worker3: it left #devboxes";
        let sent = sent_progress(Some(moved.into()), "w2", true).unwrap();
        assert_eq!((sent.phase, sent.text.as_str()), (Phase::Queued, moved));
        assert_eq!(sent_progress(None, "worker3", false), None);
        let pinned = sent_progress(Some(moved.into()), "w2", false).unwrap();
        assert_eq!(pinned.phase, Phase::Running);

        let member = Progress::new(
            Phase::Queued,
            "waiting for folder proofkin: another task works there (next in line)",
        );
        let own = ["plan 402's build".to_owned()];
        let card = folder_queue_card(&member, "worker3", &own).unwrap();
        assert_eq!(
            card.text,
            "waiting for worker3's proofkin folder: plan 402's build is using it (next in line)"
        );
        assert_eq!(
            (card.phase, card.waiting),
            (Phase::Queued, Some(Waiting::Folder))
        );
        let unknown = folder_queue_card(&member, "worker3", &[]).unwrap();
        assert_eq!(
            unknown.text,
            "waiting for worker3's proofkin folder: another task is using it (next in line)"
        );
        // A pull request step's round its peer names keeps its name (#1670).
        let round = Progress::new(
            Phase::Queued,
            "CI fix 1 of 3: waiting for folder proofkin: another task works there (next in line)",
        );
        assert_eq!(queued_folder(&round), Some("proofkin"));
        assert_eq!(
            folder_queue_card(&round, "worker3", &own).unwrap().text,
            "CI fix 1 of 3: waiting for worker3's proofkin folder: plan 402's build is using it \
             (next in line)"
        );
        let slot = Progress::new(Phase::Queued, "waiting for a free slot on worker3");
        assert_eq!(folder_queue_card(&slot, "worker3", &own), None);
        let running = Progress::new(Phase::Running, "the model is working");
        assert_eq!(folder_queue_card(&running, "worker3", &own), None);
    }

    /// Issue #1695: a pull request step's task carries its own issue, then those of the work it
    /// opens, each once and as they are when it is sent: a step issue made after that work's
    /// task was sent isn't in its commits, and its pull request closes it all the same. Work
    /// its peer didn't commit (done elsewhere, or with nothing to commit) isn't the pull
    /// request's.
    #[test]
    fn a_pull_request_steps_task_carries_the_issues_of_the_work_it_opens() {
        let plan = Plan::parse(
            "api @bob:app Add the API\n\
             ui after api @bob:app apply=api Show it\n\
             ship after ui pr @bob:app",
        )
        .unwrap();
        let key = iroh::SecretKey::generate();
        let done = |peer: &str, commit: Option<&str>| {
            let mut evidence = Evidence::new(
                crate::evidence::EvidenceKind::Task,
                peer,
                key.public(),
                key.public(),
                1,
            );
            evidence.git = Some(crate::evidence::GitCommit {
                branch: "p2p/boss/1-1".into(),
                base: "base".into(),
                commit: commit.map(Into::into),
                files: vec!["api.rs".into()],
                patch_sha256: None,
                merged: None,
                left_out: Vec::new(),
            });
            StepState::Done {
                peer: peer.into(),
                output: "did it".into(),
                evidence: Some(evidence),
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            }
        };
        let mut states = BTreeMap::from([
            ("api".to_owned(), done("bob", Some("c1"))),
            ("ui".to_owned(), done("bob", Some("c2"))),
            ("ship".to_owned(), StepState::Waiting),
        ]);
        let refs = |steps: &[(&str, Vec<&str>)]| -> HashMap<String, Vec<String>> {
            steps
                .iter()
                .map(|(step, refs)| {
                    (
                        step.to_string(),
                        refs.iter().map(|r| r.to_string()).collect(),
                    )
                })
                .collect()
        };
        let issues = crate::tracker::IssueRefs::default();
        let carried = |states: &BTreeMap<String, StepState>| {
            pr_task_issues(&plan, &plan.steps[2], states, "bob", None, &issues, None)
        };
        // The work's issues are still to make: it carries its own.
        issues.set(refs(&[("ship", vec!["acme/app#4"])]));
        assert_eq!(carried(&states), ["acme/app#4"]);
        // Made after the work's tasks were sent, they are in its task.
        issues.set(refs(&[
            ("api", vec!["acme/app#2"]),
            ("ui", vec!["acme/app#3", "acme/app#2"]),
            ("ship", vec!["acme/app#4"]),
        ]));
        assert_eq!(carried(&states), ["acme/app#4", "acme/app#2", "acme/app#3"]);
        states.insert("ui".into(), done("alice", Some("c2")));
        assert_eq!(carried(&states), ["acme/app#4", "acme/app#2"]);
        states.insert("api".into(), done("bob", None));
        assert_eq!(carried(&states), ["acme/app#4"]);
    }

    /// Step `peer`'s done work, committed on its branch.
    fn committed(peer: &str) -> StepState {
        let key = iroh::SecretKey::generate();
        let mut evidence = Evidence::new(
            crate::evidence::EvidenceKind::Task,
            peer,
            key.public(),
            key.public(),
            1,
        );
        evidence.git = Some(crate::evidence::GitCommit {
            branch: "p2p/boss/1-1".into(),
            base: "base".into(),
            commit: Some("c1".into()),
            files: vec!["a.rs".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        StepState::Done {
            peer: peer.into(),
            output: "did it".into(),
            evidence: Some(evidence),
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    fn step_refs(steps: &[(&str, &[&str])]) -> crate::tracker::IssueRefs {
        steps
            .iter()
            .map(|(step, refs)| {
                (
                    step.to_string(),
                    refs.iter().map(|r| r.to_string()).collect(),
                )
            })
            .collect()
    }

    /// Issue #2561: a plan that does several issues, each step its own with `issue=`, opens one
    /// pull request after a fan-in that joins them, and that pull request closes every one,
    /// that of the step another member did too, even when the run's tracking gave the steps no
    /// issues. A bare `#N` is in the folder's repository; a tracked run's issues stay those its
    /// tracking gave, and no other is added.
    #[test]
    fn a_pull_request_after_a_fan_in_closes_the_issue_of_each_step_it_joins() {
        let plan = Plan::parse(
            "parse @bob:app issue=#2 Fix the parser\n\
             lex @alice:app issue=acme/lib#3 Fix the lexer\n\
             join after parse,lex @bob:app apply=parse,lex Join them\n\
             ship after join pr @bob:app",
        )
        .unwrap();
        let states = BTreeMap::from([
            ("parse".to_owned(), committed("bob")),
            ("lex".to_owned(), committed("alice")),
            ("join".to_owned(), committed("bob")),
            ("ship".to_owned(), StepState::Waiting),
        ]);
        let ship = &plan.steps[3];
        let untracked = crate::tracker::IssueRefs::default();
        let at = Some("acme/app");
        let carried = pr_task_issues(&plan, ship, &states, "bob", at, &untracked, None);
        assert_eq!(carried, ["acme/app#2", "acme/lib#3"]);
        let asked = crate::pulls::Asked {
            by: "boss".into(),
            ..crate::pulls::Asked::default()
        };
        let body = crate::pulls::description(&carried, "acme/app", &asked, &[]);
        assert!(
            body.starts_with("Closes #2\nCloses acme/lib#3\n\nOpened by Proofkin"),
            "{body}"
        );
        // Tracked in another repository: its tracking's issues, its own first.
        let tracked = step_refs(&[
            ("parse", &["acme/tracker#2"]),
            ("lex", &["acme/lib#3"]),
            ("join", &["acme/tracker#9", "acme/lib#3", "acme/tracker#2"]),
            ("ship", &["acme/tracker#10"]),
        ]);
        assert_eq!(
            pr_task_issues(&plan, ship, &states, "bob", at, &tracked, None),
            [
                "acme/tracker#10",
                "acme/tracker#2",
                "acme/tracker#9",
                "acme/lib#3"
            ]
        );
    }

    #[test]
    fn a_pull_request_after_reviews_closes_every_step_issue_back_through_a_fan_in() {
        let plan = Plan::parse(
            "track: #3380\n\
             pin @alice:app Pin the version\n\
             loader @bob:app issue=#3358 Fix the loader\n\
             join after loader,pin @alice:app apply=loader,pin Join both changes\n\
             sweep after join @bob:app apply=join Check the callers\n\
             review after sweep @carol:app apply=sweep Review the changes\n\
             ship after review pr @carol:app",
        )
        .unwrap();
        let states = BTreeMap::from([
            ("pin".into(), committed("alice")),
            ("loader".into(), committed("bob")),
            ("join".into(), committed("alice")),
            ("sweep".into(), committed("bob")),
            ("review".into(), committed("carol")),
            ("ship".into(), StepState::Waiting),
        ]);
        // The review references only its own issue and the loader's. Look up the other
        // issues by step, even though other members committed the work (#3611).
        let issues = step_refs(&[
            ("pin", &["acme/app#3381"]),
            ("loader", &["acme/app#3358"]),
            ("join", &["acme/app#3382"]),
            ("sweep", &["acme/app#3383"]),
            ("review", &["acme/app#3384", "acme/app#3358"]),
            ("ship", &["acme/app#3385"]),
        ]);
        let carried = pr_task_issues(
            &plan,
            &plan.steps[5],
            &states,
            "carol",
            Some("acme/app"),
            &issues,
            None,
        );
        let body = crate::pulls::description(&carried, "acme/app", &Default::default(), &[]);
        let mut closes: Vec<_> = body.lines().filter(|l| l.starts_with("Closes ")).collect();
        closes.sort_unstable();
        assert_eq!(
            closes,
            [
                "Closes #3358",
                "Closes #3381",
                "Closes #3382",
                "Closes #3383",
                "Closes #3384",
                "Closes #3385",
            ]
        );
    }

    #[test]
    fn applying_work_an_earlier_pull_request_shipped_does_not_close_its_issues_again() {
        let plan = Plan::parse(
            "first @alice:app issue=#1 Add the feature\n\
             check after first @bob:app apply=first Check it\n\
             land after check pr @bob:app\n\
             next after land,check @bob:app apply=check issue=#4 Extend it\n\
             ship after next pr @bob:app",
        )
        .unwrap();
        let states = BTreeMap::from([
            ("first".into(), committed("alice")),
            ("check".into(), committed("bob")),
            ("land".into(), committed("bob")),
            ("next".into(), committed("bob")),
            ("ship".into(), StepState::Waiting),
        ]);
        let issues = step_refs(&[
            ("first", &["acme/app#1"]),
            ("check", &["acme/app#2", "acme/app#1"]),
            ("land", &["acme/app#3"]),
            ("next", &["acme/app#4", "acme/app#2", "acme/app#1"]),
            ("ship", &["acme/app#5"]),
        ]);
        let ship = &plan.steps[4];
        let at = Some("acme/app");
        let carried = |refs| pr_task_issues(&plan, ship, &states, "bob", at, refs, None);
        assert_eq!(
            commit_issues(&plan, &plan.steps[3], at, &issues),
            ["acme/app#4"]
        );
        assert_eq!(carried(&issues), ["acme/app#5", "acme/app#4"]);
        assert_eq!(carried(&Default::default()), ["acme/app#4"]);
    }

    /// Issue #2561: a plan that does one issue (`issue=#N` on its one step) still has its pull
    /// request close it, tracked or not; untracked, `#N` is in the repository the folder links
    /// (`host/owner/repo` off github.com), and with none, nothing is guessed.
    #[test]
    fn a_single_issue_plans_pull_request_still_closes_its_issue() {
        let plan = Plan::parse(
            "fix @bob:app issue=#7 Fix it\n\
             ship after fix pr @bob:app",
        )
        .unwrap();
        let states = BTreeMap::from([
            ("fix".to_owned(), committed("bob")),
            ("ship".to_owned(), StepState::Waiting),
        ]);
        let ship = &plan.steps[1];
        let untracked = crate::tracker::IssueRefs::default();
        let on = |repo, issues| pr_task_issues(&plan, ship, &states, "bob", repo, issues, None);
        assert_eq!(on(Some("acme/app"), &untracked), ["acme/app#7"]);
        assert_eq!(
            on(Some("git.example.com/acme/app"), &untracked),
            ["acme/app#7"]
        );
        assert!(on(None, &untracked).is_empty());
        // GitHub reads `acme/app#7` on the pull request's own host, so an issue on another host
        // isn't given to it, where it would close the one of that number there.
        let hosted = Plan::parse(
            "fix @bob:app issue=corp.ghe.com/acme/app#7 Fix it\n\
             ship after fix pr @bob:app",
        )
        .unwrap();
        let hosted_on = |repo| {
            let ship = &hosted.steps[1];
            pr_task_issues(&hosted, ship, &states, "bob", repo, &untracked, None)
        };
        assert_eq!(hosted_on(Some("corp.ghe.com/acme/app")), ["acme/app#7"]);
        assert!(hosted_on(Some("acme/app")).is_empty());
        let tracked = step_refs(&[("fix", &["acme/app#7"]), ("ship", &["acme/app#8"])]);
        assert_eq!(on(Some("acme/app"), &tracked), ["acme/app#8", "acme/app#7"]);
        // Work its peer didn't commit isn't the pull request's.
        let mut elsewhere = states.clone();
        elsewhere.insert("fix".into(), committed("alice"));
        assert!(
            pr_task_issues(
                &plan,
                ship,
                &elsewhere,
                "bob",
                Some("acme/app"),
                &untracked,
                None
            )
            .is_empty()
        );
    }

    #[test]
    fn a_private_issues_title_and_another_hosts_issues_stay_out_of_a_folders_commits() {
        let text = |public| crate::plan::IssueText {
            host: "corp.ghe.com".to_owned(),
            public,
            ..crate::plan::IssueText::works_on(
                "acme/app#497",
                "acme/app#497 Rotate the corp signing keys\n\nThe keys are a year old.",
            )
        };
        let title = Some("Rotate the corp signing keys".to_owned());
        for (repo, private) in [
            (Some("corp.ghe.com/Acme/App"), title.clone()),
            (None, title.clone()),
            (Some("acme/app"), None),
            (Some("corp.ghe.com/acme/site"), None),
        ] {
            assert_eq!(issue_subject(&[text(false)], repo), private, "{repo:?}");
            assert_eq!(issue_subject(&[text(true)], repo), title, "{repo:?}");
        }

        let plan = Plan::parse("fix @bob:app issue=#497 Fix it").unwrap();
        let issues = step_refs(&[("fix", &["acme/app#497"])]);
        issues.on_host("corp.ghe.com");
        let refs = |repo| commit_issues(&plan, &plan.steps[0], repo, &issues);
        assert_eq!(refs(Some("corp.ghe.com/acme/app")), ["acme/app#497"]);
        assert_eq!(refs(None), ["acme/app#497"]);
        assert!(refs(Some("acme/app")).is_empty());
    }

    /// The most bytes [`run_plan_with`]'s future may take (#1532). It took 7,208 before the run
    /// kept its state and the futures it awaits on the heap, and 1,688 after, in a debug build
    /// on Windows.
    const PLAN_RUN_FUTURE_LIMIT: usize = 2048;

    /// Issue #1532: the plan run's future stays small, so polling it doesn't overflow a test
    /// thread's stack (2 MiB) in a debug build. What the run keeps across an `.await`, and the
    /// future it awaits there, are part of that future unless they live on the heap.
    #[tokio::test]
    async fn the_plan_runs_future_stays_under_its_size_limit() {
        use crate::agent::{AgentConfig, Network};
        let mut config = AgentConfig::new("boss", iroh::SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, _events) = Agent::bind(config).await.unwrap();
        let plan = Plan::parse("build @w1:app Build it").unwrap();
        let (squads, ctx) = (SquadStore::default(), RunContext::default());
        // Built and never polled: the run doesn't start.
        let run = run_plan_with(&agent, &squads, &plan, &ctx, |_, _| {});
        let size = std::mem::size_of_val(&run);
        drop(run);
        agent.shutdown().await;
        assert!(
            size <= PLAN_RUN_FUTURE_LIMIT,
            "run_plan_with's future takes {size} bytes, over its limit of \
             {PLAN_RUN_FUTURE_LIMIT}: keep what the run holds across an await on the heap"
        );
    }

    // The other public ways a test drives a whole run on its own thread (#4474) have a size
    // test each: `run_plan`, `ReadyRun::run` (also for a schedule's run, which only prepares it
    // differently) and `execute` below, and `ReadyResume::run` and `run_cancellable` in
    // `src/resume.rs`. Two ways have none:
    // - `TeamRunner::run`: no test drives it itself. An agent that leads a team awaits it in the
    //   task it spawns for the step, and a spawned task's future is on the heap.
    // - The factory's `Runner::run`: it evaluates an agent and runs no plan. It sends each case
    //   to a worker as a task, so it holds none of what makes a plan's run large (it takes 8,824
    //   bytes in a debug build on Windows).

    /// The most bytes [`run_plan`]'s future may take (#4474). It took 5,360 while it held the
    /// run's context and the run itself, and 64 now that both are on the heap, in a debug build
    /// on Windows.
    const RUN_PLAN_FUTURE_LIMIT: usize = 256;

    /// The most bytes [`ReadyRun::run`]'s future may take (#4474). It took 27,664 while it held
    /// the run's state and the tracker's, retrospective's and lessons' futures, and 3,056 now
    /// that they are on the heap, in a debug build on Windows. What is left is the [`ReadyRun`]
    /// it takes by value (3,032).
    const READY_RUN_FUTURE_LIMIT: usize = 3584;

    /// The most bytes [`execute`]'s future may take (#4474). It took 27,704 while it held
    /// [`ReadyRun::run`]'s, and 48 now that that is on the heap, in a debug build on Windows.
    const EXECUTE_FUTURE_LIMIT: usize = 256;

    /// A boss whose runs are built and never polled, with its profile in `home`.
    async fn boss_that_runs_nothing(home: &std::path::Path) -> (Agent, crate::profile::Profile) {
        use crate::agent::{AgentConfig, Network};
        let profile = crate::profile::Profile::open_in(home, "boss").unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, _events) = Agent::bind(config).await.unwrap();
        (agent, profile)
    }

    /// Issue #4474: [`run_plan`]'s future stays small too: it holds neither the context it makes
    /// nor the run, so polling it doesn't overflow a test thread's stack in a debug build.
    #[tokio::test]
    async fn run_plans_future_stays_under_its_size_limit() {
        let home = tempfile::tempdir().unwrap();
        let (agent, _) = boss_that_runs_nothing(home.path()).await;
        let plan = Plan::parse("build @w1:app Build it").unwrap();
        let squads = SquadStore::default();
        let run = run_plan(&agent, &squads, &plan, |_, _| {});
        let size = std::mem::size_of_val(&run);
        drop(run);
        agent.shutdown().await;
        assert!(
            size <= RUN_PLAN_FUTURE_LIMIT,
            "run_plan's future takes {size} bytes, over its limit of {RUN_PLAN_FUTURE_LIMIT}: \
             keep what the run holds across an await on the heap"
        );
    }

    /// Issue #4474: the future of a run [`start`] made ready stays near the size of what it
    /// takes by value, with what it holds and awaits on the heap.
    #[tokio::test]
    async fn a_ready_runs_future_stays_under_its_size_limit() {
        let home = tempfile::tempdir().unwrap();
        let (agent, profile) = boss_that_runs_nothing(home.path()).await;
        let ready = start(&agent, &profile, "track: off\nnight offline @away").unwrap();
        let run = ready.run(&agent, |_, _| {});
        let size = std::mem::size_of_val(&run);
        drop(run);
        agent.shutdown().await;
        assert!(
            size <= READY_RUN_FUTURE_LIMIT,
            "ReadyRun::run's future takes {size} bytes, over its limit of \
             {READY_RUN_FUTURE_LIMIT}: keep what the run holds across an await on the heap"
        );
    }

    /// Issue #4474: [`execute`]'s future holds neither the run it makes ready nor its future.
    #[tokio::test]
    async fn an_executed_plans_future_stays_under_its_size_limit() {
        let home = tempfile::tempdir().unwrap();
        let (agent, profile) = boss_that_runs_nothing(home.path()).await;
        let text = "track: off\nnight offline @away";
        let run = execute(&agent, &profile, text, |_, _| {});
        let size = std::mem::size_of_val(&run);
        drop(run);
        agent.shutdown().await;
        assert!(
            size <= EXECUTE_FUTURE_LIMIT,
            "execute's future takes {size} bytes, over its limit of {EXECUTE_FUTURE_LIMIT}: \
             keep what the run holds across an await on the heap"
        );
    }

    /// Issue #2962: a step its timeout cancelled after it made progress is tried again now, in
    /// its run, while the run goes on: it and the steps skipped behind it, down the chain, wait
    /// again; a step skipped behind another failed step too stays skipped. It goes to the
    /// member that kept its work, with twice its timeout, its card saying so.
    #[tokio::test]
    async fn a_timed_out_step_is_tried_again_now_in_its_run_with_twice_its_timeout() {
        use crate::run_ledger::{Ledger, RunLedger, TaskEnd};
        let agent = boss_with(
            r#"{ "name": "w", "trust": { "own": true },
                 "hello": { "capabilities": ["copilot"],
                            "shares": [{ "name": "app", "access": "workspace-write" }] },
                 "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 8 }],
                 "steps": {
                     "a": { "progress": { "phase": "running", "text": "Editing",
                         "activity": { "tool_calls": 4, "edits": 3, "files": ["src/lib.rs"],
                                       "idle_secs": 0 } } },
                     "x": { "result": { "ok": false, "output": "it broke" } } } }"#,
        )
        .await;
        let plan = Plan::parse(
            "a @w:app timeout=1s Build it\nb @w:app Keep going\nx @w:app Other\n\
             c after a @w:app Then\nd after c @w:app Then more\ne after a,x @w:app Both",
        )
        .unwrap();
        let retries = crate::plan::RunRetries::default();
        let (updates, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let dir = tempfile::tempdir().unwrap();
        let run = {
            let (agent, retries) = (agent.clone(), retries.clone());
            let ledger = Ledger::open(dir.path(), "run-1", None);
            tokio::spawn(async move {
                let ctx = RunContext {
                    ledger,
                    retries,
                    ..RunContext::default()
                };
                run_plan_with(&agent, &SquadStore::default(), &plan, &ctx, |id, state| {
                    let _ = updates.send((id.to_owned(), state.clone()));
                })
                .await;
            })
        };
        let mut states: HashMap<String, StepState> = HashMap::new();
        let failed = |states: &HashMap<String, StepState>, id: &str, timeout: &str| {
            matches!(states.get(id), Some(StepState::Failed { error, .. })
                if error.starts_with(&format!("cancelled: it took longer than its timeout={timeout}")))
        };
        let is = |states: &HashMap<String, StepState>, id: &str, want: fn(&StepState) -> bool| {
            states.get(id).is_some_and(want)
        };
        let skipped: fn(&StepState) -> bool = |s| matches!(s, StepState::Skipped { .. });
        let waiting: fn(&StepState) -> bool = |s| matches!(s, StepState::Waiting);
        let running: fn(&StepState) -> bool = |s| matches!(s, StepState::Running { .. });
        until(
            &mut seen,
            &mut states,
            "a times out, c, d and e are skipped",
            |s| failed(s, "a", "1s") && ["c", "d", "e"].iter().all(|id| is(s, id, skipped)),
        )
        .await;
        let cut = retries.now().cut["a"].clone();
        assert_eq!((cut.peer.as_str(), cut.edits), ("w", 3));
        assert_eq!(cut.files, ["src/lib.rs"]);
        assert!(
            cut.task_id.is_some(),
            "the branch keeping its work is named after it"
        );

        let asked = retries.ask("a").await.expect("a is tried again");
        until(&mut seen, &mut states, "a, c and d wait again", |s| {
            ["a", "c", "d"].iter().all(|id| is(s, id, waiting))
        })
        .await;
        assert!(is(&states, "e", skipped), "x failed too: {:?}", states["e"]);
        let tried = retries.of("a").expect("a is tried again");
        assert_eq!(asked, tried, "its ask is answered with what is kept");
        assert_eq!((tried.cut_at, tried.timeout), (1, 2));
        assert_eq!(tried.taken_back, ["c", "d"]);
        until(&mut seen, &mut states, "a runs again", |s| {
            is(s, "a", running)
        })
        .await;
        let StepState::Running {
            peer,
            progress: Some(progress),
        } = &states["a"]
        else {
            panic!("{:?}", states["a"]);
        };
        assert_eq!(peer, "w");
        let note = "tried again now with timeout=2s: its timeout=1s cut it short after 3 edits";
        assert!(progress.text.contains(note), "{}", progress.text);
        until(
            &mut seen,
            &mut states,
            "a times out again with twice its timeout",
            |s| failed(s, "a", "2s"),
        )
        .await;
        // The ledger says the second try went on from the first's work (#4402).
        let ledger = RunLedger::load(dir.path(), "run-1").unwrap();
        let tries: Vec<_> = (ledger.steps["a"].executions.iter())
            .map(|task| (task.end, task.continues))
            .collect();
        let timed_out = Some(TaskEnd::TimedOut);
        assert_eq!(tries, [(timed_out, false), (timed_out, true)]);
        run.abort();
        agent.shutdown().await;
    }

    /// Issue #4431: a run that takes an ask to try a step again now late says in the ask's log
    /// line what it was doing: here, saving its record.
    #[tokio::test]
    async fn a_run_held_by_a_slow_save_says_so_when_it_takes_an_ask_late() {
        let agent = boss_with(
            r#"{ "name": "w", "trust": { "own": true },
                 "hello": { "capabilities": ["copilot"],
                            "shares": [{ "name": "app", "access": "workspace-write" }] },
                 "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 2 }],
                 "steps": { "build": { "result": { "output": "built" } } } }"#,
        )
        .await;
        let plan = Plan::parse("build @w:app Build it").unwrap();
        let slow = Duration::from_millis(500);
        let (retries, lines) =
            crate::plan::RunRetries::logged(crate::plan::retry_now::Retries::default(), slow);
        // The ask waits before the run starts, so the run's first look takes it.
        let asked = retries.ask_within("run-1", "build", Duration::ZERO).await;
        assert_eq!(asked, Ok(None));
        let ctx = RunContext {
            retries,
            ..RunContext::default()
        };
        let mut saves = 0;
        run_plan_with(&agent, &SquadStore::default(), &plan, &ctx, |_, _| {
            saves += 1;
            if saves == 1 {
                std::thread::sleep(slow * 4);
            }
        })
        .await;
        agent.shutdown().await;
        let lines = lines.lock().unwrap();
        let [line] = lines.as_slice() else {
            panic!("{lines:?}");
        };
        assert!(
            line.contains("answer: refused: it didn't time out"),
            "{line}"
        );
        assert!(line.contains("; the run was saving the run for "), "{line}");
    }

    /// Takes in the steps' states `seen` into `states` until `wanted` holds for them.
    async fn until(
        seen: &mut tokio::sync::mpsc::UnboundedReceiver<(String, StepState)>,
        states: &mut HashMap<String, StepState>,
        what: &str,
        wanted: impl Fn(&HashMap<String, StepState>) -> bool,
    ) {
        let taken = tokio::time::timeout(Duration::from_secs(60), async {
            while !wanted(states) {
                let (id, state) = seen.recv().await.expect("the run goes on");
                states.insert(id, state);
            }
        })
        .await;
        assert!(taken.is_ok(), "{what}: {states:#?}");
    }

    /// Runs plan `text` on `agent` in the background: what each step's card says, as it
    /// changes, and the run, to stop.
    fn run_in_background(
        agent: &Agent,
        text: &str,
    ) -> (
        tokio::sync::mpsc::UnboundedReceiver<StepState>,
        tokio::task::JoinHandle<()>,
    ) {
        let (updates, seen) = tokio::sync::mpsc::unbounded_channel();
        let (agent, plan) = (agent.clone(), Plan::parse(text).unwrap());
        let run = tokio::spawn(async move {
            let (squads, ctx) = (SquadStore::default(), RunContext::default());
            run_plan_with(&agent, &squads, &plan, &ctx, |_, state| {
                let _ = updates.send(state.clone());
            })
            .await;
        });
        (seen, run)
    }

    /// The first card among `seen` that `wanted` picks; fails on a failed step.
    async fn seen_card(
        seen: &mut tokio::sync::mpsc::UnboundedReceiver<StepState>,
        wanted: impl Fn(&StepState) -> bool,
    ) -> StepState {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let state = seen.recv().await.expect("the run goes on");
                assert!(!matches!(state, StepState::Failed { .. }), "{state:?}");
                if wanted(&state) {
                    return state;
                }
            }
        })
        .await
        .expect("the card comes")
    }

    /// Issue #2205: a member too old to report its hourly quota refuses a step for it. The
    /// step neither fails nor uses an attempt: it waits at the boss, its card naming the limit
    /// the refusal gives, for a task to leave the member's hour.
    #[tokio::test]
    async fn a_quota_refusal_makes_a_step_wait_instead_of_failing() {
        let agent = boss_with(
            r#"{ "name": "old", "trust": { "own": true },
                 "hello": { "capabilities": ["copilot"],
                            "shares": [{ "name": "app", "access": "workspace-write" }] },
                 "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 2 }],
                 "steps": { "build": { "result": { "ok": false, "refused": true,
                     "output": "old refused the task: boss reached its limit of 2 tasks per hour"
                 } } } }"#,
        )
        .await;
        let (mut seen, run) = run_in_background(&agent, "build @old:app Build it");
        let waiting = seen_card(&mut seen, |state| {
            matches!(state, StepState::WaitingForPeer { .. })
        })
        .await;
        let StepState::WaitingForPeer { progress } = waiting else {
            unreachable!()
        };
        assert!(
            progress
                .text
                .starts_with("waiting for old's hourly limit (2 tasks): it frees one at "),
            "{}",
            progress.text
        );
        run.abort();
        agent.shutdown().await;
    }

    /// Issue #2205: a step pinned to a member that reports it reached its hourly limit for the
    /// boss isn't sent there: it waits at the boss, its card saying when the member frees a
    /// task, and is sent once a task leaves the member's hour.
    #[tokio::test]
    async fn a_step_pinned_to_a_member_at_its_hourly_limit_waits_and_runs_when_it_frees() {
        let agent = boss_with(
            r#"{ "name": "busy", "trust": { "own": true },
                 "hello": { "capabilities": ["copilot"],
                            "shares": [{ "name": "app", "access": "workspace-write" }] },
                 "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 2,
                                "quota": { "per_hour": 1, "used": 1, "frees_in_secs": 3 } }] }"#,
        )
        .await;
        let (mut seen, run) = run_in_background(&agent, "build @busy:app Build it");
        let StepState::WaitingForPeer { progress } = seen_card(&mut seen, |state| {
            matches!(
                state,
                StepState::WaitingForPeer { .. } | StepState::Running { .. }
            )
        })
        .await
        else {
            panic!("it waits at the boss first");
        };
        assert!(
            progress
                .text
                .starts_with("waiting for busy's hourly limit (1 tasks): it frees one at "),
            "{}",
            progress.text
        );
        let running = seen_card(&mut seen, |state| {
            matches!(state, StepState::Running { .. })
        })
        .await;
        assert!(
            matches!(&running, StepState::Running { peer, .. } if peer == "busy"),
            "{running:?}"
        );
        run.abort();
        agent.shutdown().await;
    }

    /// Issue #2267: a run keeps its ledger beside its record as it goes, through the run's own
    /// hooks: its step's placement on its member, the model and the usage its result names, and
    /// a wall time that adds up; never the step's prompt or its result's output.
    #[tokio::test]
    async fn a_run_keeps_its_ledger_beside_its_record_without_the_prompt_or_the_output() {
        use crate::run_ledger::{Ledger, RunLedger, StepEnd};
        let agent = boss_with(
            r#"{ "name": "w1", "trust": { "own": true },
                 "hello": { "capabilities": ["copilot"],
                            "shares": [{ "name": "app", "access": "workspace-write" }] },
                 "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 2 }],
                 "steps": { "build": { "result": {
                     "output": "OUTPUT-c0ffee: the change is in",
                     "model": "claude-opus-5.5 (high reasoning)",
                     "usage": { "input_tokens": 1200, "cached_input_tokens": 800,
                                "output_tokens": 300, "premium_requests": 15.0 } } } } }"#,
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let text = "build @w1:app timeout=30m PROMPT-decaf: change the thing";
        let plan = Plan::parse(text).unwrap();
        let ctx = RunContext {
            run_id: Some("run-1".into()),
            ledger: Ledger::open(dir.path(), "run-1", None),
            ..RunContext::default()
        };
        let states = run_plan_with(&agent, &SquadStore::default(), &plan, &ctx, |_, _| {}).await;
        assert!(
            matches!(states["build"], StepState::Done { .. }),
            "{states:?}"
        );
        let kept = RunLedger::load(dir.path(), "run-1").expect("kept as the run went");
        assert_eq!(kept.steps["build"].ended, Some(StepEnd::Done));
        let mut record =
            crate::runs::RunRecord::new("boss", &agent.id().to_string(), text, &plan, &states, 0);
        record.id = "run-1".into();
        record.save(dir.path()).unwrap();
        ctx.ledger.finish(&record);
        agent.shutdown().await;

        let file = std::fs::read_to_string(RunLedger::path(dir.path(), "run-1")).unwrap();
        assert!(
            !file.contains("PROMPT-decaf") && !file.contains("OUTPUT-c0ffee"),
            "{file}"
        );
        assert!(dir.path().join("run-1").join("run.json").is_file());
        let ledger = RunLedger::load(dir.path(), "run-1").unwrap();
        assert!(ledger.finished_unix_ms.is_some());
        let build = &ledger.steps["build"];
        let [execution] = build.executions.as_slice() else {
            panic!("{:?}", build.executions);
        };
        assert_eq!(
            (execution.member.as_str(), execution.end),
            ("w1", Some(crate::run_ledger::TaskEnd::Finished))
        );
        assert!(execution.task.is_some());
        assert!(execution.counted_ms.is_some());
        assert_eq!(
            (execution.model.as_deref(), execution.effort.as_deref()),
            (Some("claude-opus-5.5"), Some("high"))
        );
        let usage = execution.usage.clone().unwrap_or_default();
        assert_eq!(
            (
                usage.input_tokens,
                usage.cached_input_tokens,
                usage.output_tokens,
                usage.premium_requests,
                usage.cost_usd
            ),
            (Some(1_200), Some(800), Some(300), Some(15.0), None)
        );
        assert_eq!(ledger.totals.usage, usage);
        for split in [&build.time["run-1"], &execution.split, &ledger.totals.time] {
            assert!(split.adds_up(), "{split:?}");
        }
        assert_eq!(build.time["run-1"], ledger.totals.time);
    }

    /// #4742: a run that bumps a protected release opens its pull request only while its owner
    /// allows the release, looked at before anything else about the pull request is. Any other
    /// run isn't asked.
    #[tokio::test]
    async fn a_releases_bump_opens_its_pull_request_only_while_its_owner_allows_it() {
        use crate::plan::testing::{BUMP, BUMP_EMPTY, BUMP_REFUSED, BUMPER};
        use crate::repo_lessons::release_flow::tests::{protected_bump, turn_off};

        let (_root, profile, repo) = protected_bump().await;
        let agent = boss_with(BUMPER).await;
        let plan = Plan::parse(BUMP).unwrap();
        for (release, off, expected) in [
            (true, false, BUMP_EMPTY),
            (true, true, BUMP_REFUSED),
            (false, true, BUMP_EMPTY),
        ] {
            if release && off {
                turn_off(&profile, &repo);
            }
            let ctx = RunContext {
                owner_profile: Some(profile.clone()),
                release,
                ..RunContext::default()
            };
            let states =
                run_plan_with(&agent, &SquadStore::default(), &plan, &ctx, |_, _| {}).await;
            let StepState::Failed { error, .. } = &states["ship"] else {
                panic!("{states:?}");
            };
            let case = format!("release: {release}, turned off: {off}");
            assert!(error.contains(expected), "{case}: {error}");
        }
        agent.shutdown().await;
    }
}
