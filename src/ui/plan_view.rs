//! What the plan view (#1399) shows of a plan and its run beyond the tasks of its steps (see
//! docs/plan-view-data.md). Each step has a card for its step card, the plan's Timeline and
//! its table: its kind and who runs it, its model and reasoning effort and where they come
//! from, the peer it runs on, its attempts, when it started, what it waited for and when, its
//! checks, its pull request and why it failed. Each step also carries the plan as a whole:
//! what it is about, when it started and ended, and its `wait:` lines with the plans working on
//! what they wait for.

use super::*;
use crate::evidence::{Evidence, NotAffected};
use crate::plan::{NamedIssue, Paused, Step, Target, Wait, WaitOn};
use crate::protocol::{Ci, Phase, Progress, Waiting};

/// The most waits a step's card keeps: the oldest go first.
const MAX_WAITS: usize = 50;
/// The longest a step's failure reason is, in characters.
const MAX_FAILURE: usize = 200;

/// What the plan view shows of a plan step beyond its task. Set from the plan when the step's
/// task is made ([`StepCard::of`], [`StepCard::choose`]), then from each state the step goes
/// through ([`show_state`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StepCard {
    /// What runs it, as the plan graph names its kinds: `model`, `squad`, `approval` (a
    /// sign-off), `pr` (a pull request step), `team`, `availability` or `workiq`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) kind: String,
    /// Who runs it, as its plan names them: `@alice:app`, `#qa:app`, `@carol` for a sign-off,
    /// the lead for a team step; where it was moved to, once moved before it started.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) who: String,
    /// The model it runs on and the reasoning effort it works at, for a step that runs a
    /// model, as far as they are known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) model: Option<Chosen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) effort: Option<Chosen>,
    /// The peer it runs or ran on, once it was sent to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) peer: Option<String>,
    /// For a step that runs a model: the attempt it is on (or ended on), and how many it may
    /// make.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) attempt: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) attempts: Option<u32>,
    /// When it started, by this agent's clock: when it was first sent to its peer, or a
    /// sign-off to its approver. None until then. When it ended is its task's `finished_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) started_ms: Option<u128>,
    /// Whether work on it began, which being sent (`started_ms`) doesn't say: its peer reported
    /// some, not only its place in line, or a step no peer queues was asked. Kept once it
    /// queues again, waits or ends (see [`began`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) ran: bool,
    /// What it waited for and waits for, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) waits: Vec<StepWait>,
    /// Its checks as its signed record has them, once it ended.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) checks: Vec<CheckSeen>,
    /// Checks left for CI to decide, not local passes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) left_to_ci: Vec<String>,
    /// For `changed` in `left_to_ci`: the files whose tests no Cargo target is known to hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) left_to_ci_warning: Option<String>,
    /// Its checks its signed record has as not affected by its change, unrun, each with why
    /// (#2884), once it ended: never among `checks`, never as passed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) not_affected: Vec<NotAffected>,
    /// For a pull request step: where its pull request is. Its number and link are its task's
    /// `pull`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) pull: Option<PullSeen>,
    /// Display only until the peer reports its pull. `TaskView::pull` also drives
    /// overlap detection and the controls for a step already following a pull.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) continuing_pull: Option<crate::pulls::retry::PullRef>,
    /// The issue references sent to this pull request step, including work it carries.
    #[serde(skip)]
    pub(super) closes: Vec<String>,
    /// For a failed step: why, in a line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) failure: Option<String>,
    /// While it waits in the boss's line for room (#1839): its place there, what it waits for,
    /// the priority it waits at and whether waiting long moved it up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) line: Option<crate::plan::Place>,
    /// What the boss said when it sent it to the peer it runs or ran on (#1943): why it moved
    /// there, the members it skipped and why, or that it runs again with more time. Kept once
    /// its peer's progress says other things; none while it waits to be sent, or when the
    /// boss only said it sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) placed: Option<String>,
    /// In a run that resumes another: what it goes on from, or why it starts over, if its
    /// timeout cut work short there (#4837). None once it was skipped or tried again now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) kept_work: Option<crate::plan::GoesOn>,
    /// For a fan-in (`apply=a,b`): how many files its merge left conflicted for its model, 0
    /// for none, once its peer said (#3830).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) conflicts: Option<u32>,
    /// Its activity log (#2783): its newest events, and each of its attempts' and rounds' log
    /// with what it left out and a line that sums it up, as kept beside the run's record (see
    /// [`crate::step_activity`]). Kept once it ended, and after a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) activity: Option<crate::step_activity::ActivityView>,
    /// It waits to be sent again, by the boss: what it says once sent is why it went there.
    #[serde(skip)]
    pub(super) unsent: bool,
    /// How far its attempt, or a pull request step's round, got while it runs (#1600): what
    /// Move to… says moving it now drops. Not part of the plan view.
    #[serde(skip)]
    pub(super) so_far: SoFar,
}

/// Whether a running step of `kind` that says `progress` is worked on, not only sent. What the
/// boss itself says of a step it sent, moved or took up again after a restart is untimed: only
/// what its peer reports has `since_ms`. A team step's lead is `running` before its model has a
/// slot too, so that counts only while it says the model writes the team plan (`drafting`).
fn began(kind: &str, progress: Option<&Progress>) -> bool {
    if progress.is_some_and(on_its_way) {
        return false;
    }
    matches!(kind, "approval" | "availability" | "workiq")
        || progress.is_some_and(|p| {
            p.since_ms.is_some() && !(kind == "team" && p.phase == Phase::Running && !p.drafting)
        })
}

/// Whether work that says `progress` isn't worked on now: it waits for a slot, a folder or its
/// peer.
fn on_its_way(progress: &Progress) -> bool {
    matches!(
        progress.phase,
        Phase::Queued | Phase::PeerPaused | Phase::Reconnecting
    ) || matches!(
        progress.waiting,
        Some(Waiting::Folder | Waiting::Holder | Waiting::Upgrade)
    )
}

/// Takes in what the peer of single task `t` reports: its card says it ran, as a step's does.
pub(super) fn task_reported(t: &mut TaskView, progress: Progress) {
    t.card.ran |= !on_its_way(&progress);
    t.progress = Some(progress);
}

/// How far a running step's attempt, or a pull request step's round in progress, got as its
/// peer said (#1600). Its progress no longer says what the model did once the attempt's
/// checks run, so that is kept here until the next attempt or round.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SoFar {
    /// For a pull request step: the round in progress, as its peer names it ("review round 1
    /// of 3", "CI fix 2 of 2", "conflict update with main at `abc1234`"); none between rounds
    /// or before its peer named it.
    pub(super) round: Option<String>,
    /// The attempt its model is on (of the round, for a pull request step), and how many it
    /// may make.
    pub(super) attempt: Option<u32>,
    pub(super) attempts: Option<u32>,
    /// What the model did in that attempt, as its peer last said (peers that say).
    pub(super) activity: Option<crate::protocol::Activity>,
}

impl SoFar {
    /// Takes in `progress`, which its peer just sent for the running step (`pull`: a pull
    /// request step): a new round or attempt starts over, and a pull request step that waits
    /// for something is in no round.
    fn saw(&mut self, progress: &Progress, pull: bool) {
        if pull && progress.waiting.is_some() {
            *self = Self::default();
            return;
        }
        if let Some(round) = pull.then(|| pull_round_named(&progress.text)).flatten()
            && self.round.as_deref() != Some(round)
        {
            *self = Self {
                round: Some(round.to_owned()),
                ..Self::default()
            };
        }
        if progress.attempt.is_some() && progress.attempt != self.attempt {
            self.attempt = progress.attempt;
            self.activity = None;
        }
        if progress.attempts.is_some() {
            self.attempts = progress.attempts;
        }
        if let Some(activity) = &progress.activity {
            self.activity = Some(activity.clone());
        }
    }
}

/// The round a pull request step's progress `text` names, as its peer words it (#1600): a
/// review round or CI fix ("review round 1 of 3", "CI fix 3, asked for"), or an update of its
/// branch with its base ("conflict update with main at `abc1234`").
fn pull_round_named(text: &str) -> Option<&str> {
    const ROUNDS: [&str; 4] = [
        "review round ",
        "CI fix ",
        "conflict update with ",
        "update with ",
    ];
    text.split("; ").find_map(|part| {
        let part = part
            .strip_prefix("pull request #")
            .and_then(|rest| rest.split_once(": "))
            .map_or(part, |(_, rest)| rest);
        let end = [": ", " · "]
            .iter()
            .filter_map(|sep| part.find(sep))
            .min()
            .unwrap_or(part.len());
        let round = &part[..end];
        ROUNDS
            .iter()
            .any(|kind| round.starts_with(kind))
            .then_some(round)
    })
}

/// A step's model or reasoning effort, and where it comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Chosen {
    pub(super) name: String,
    pub(super) from: ChosenFrom,
    /// Whether it is a default: not the step's own.
    pub(super) default: bool,
}

impl Chosen {
    fn new(name: String, from: ChosenFrom) -> Self {
        Self {
            name,
            default: from != ChosenFrom::Step,
            from,
        }
    }
}

/// Where a step's model or effort comes from, first to last as they resolve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ChosenFrom {
    /// The step's own (`model=`, `effort=`).
    Step,
    /// Its plan's default (`model:`, `effort:`).
    Plan,
    /// The model of the agent it acts as (`agent=`).
    Agent,
    /// Its peer's default for the step's provider.
    Peer,
}

/// What a plan step waited for, from when until when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StepWait {
    /// What for: `slot` (a free task slot on its peer), `folder` (a free folder), `ci` (its
    /// pull request's CI to finish or start), `github` (a review, or what GitHub reports),
    /// `merge`, `person`, `signoff`, `retry`, `peer` (its peer to finish its work),
    /// `peer_paused` (its peer to resume), `holder` (the member that holds its branch to come
    /// back), `upgrade` (its peer to upgrade), `approval` (a sign-off's answer) or `other`.
    pub(super) kind: String,
    pub(super) since_ms: u128,
    /// When it stopped waiting for it; none while it still does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) until_ms: Option<u128>,
}

/// A step's check as its signed record has it: whether it passed and how long it took.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CheckSeen {
    pub(super) name: String,
    pub(super) passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) warning: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) timed_out_to_ci: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) toolchain: Option<crate::toolchain::Versions>,
    pub(super) millis: u64,
}

/// Where a pull request step's pull request is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PullSeen {
    pub(super) state: PullState,
    /// How CI stands on its head, as its folder's agent last said (none: it didn't say yet,
    /// or doesn't); once the step ended, as it stood last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) ci: Option<Ci>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PullState {
    /// Not opened yet.
    #[default]
    NotOpen,
    Open,
    Merged,
    /// Closed without being merged.
    Closed,
}

impl StepCard {
    /// Plan step `step`'s card before it starts: what runs it and `who` (its target as its
    /// task first shows it), the model and effort it names itself and the attempts it may
    /// make.
    pub(super) fn of(step: &Step, who: String) -> Self {
        let runs_model = step.runs_model();
        let own = |value: &Option<String>| {
            value
                .clone()
                .filter(|_| runs_model)
                .map(|name| Chosen::new(name, ChosenFrom::Step))
        };
        Self {
            kind: crate::runs::step_kind(step).to_owned(),
            who,
            model: own(&step.model),
            effort: own(&step.effort),
            attempts: runs_model.then(|| {
                step.task_attempts()
                    .unwrap_or(1)
                    .clamp(1, crate::evidence::MAX_ATTEMPTS)
            }),
            pull: step.pr.then(PullSeen::default),
            ..Self::default()
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn runs_model(&self) -> bool {
        matches!(self.kind.as_str(), "model" | "squad")
    }

    /// Its model and effort as they resolve: its own, then its plan's defaults (`model:`,
    /// `effort:`), then the model of the agent it acts as (which `ready`, the step as
    /// prepared to run, has), then `peer`'s defaults (see [`StepCard::peer_defaults`]).
    pub(super) fn choose(
        &mut self,
        step: &Step,
        plan: &Plan,
        ready: Option<&Step>,
        peer: Option<&PeerInfo>,
    ) {
        if !step.runs_model() {
            return;
        }
        let chosen =
            |value: Option<&String>, from| value.cloned().map(|name| Chosen::new(name, from));
        self.model = chosen(step.model.as_ref(), ChosenFrom::Step)
            .or_else(|| chosen(plan.model.as_ref(), ChosenFrom::Plan))
            .or_else(|| chosen(ready.and_then(|r| r.model.as_ref()), ChosenFrom::Agent));
        self.effort = chosen(step.effort.as_ref(), ChosenFrom::Step)
            .or_else(|| chosen(plan.effort.as_ref(), ChosenFrom::Plan));
        if let Some(peer) = peer {
            self.peer_defaults(step.provider, peer);
        }
    }

    /// What `peer` runs a step of `provider` on when neither the step, its plan nor its agent
    /// names a model or effort: what its owner set for the provider, else for the effort the
    /// model's own, as its accounts offer the model.
    pub(super) fn peer_defaults(&mut self, provider: Provider, peer: &PeerInfo) {
        if !self.runs_model() {
            return;
        }
        let choice = crate::models::choice(&peer.models, provider);
        let from_peer =
            |chosen: &Option<Chosen>| chosen.as_ref().is_none_or(|c| c.from == ChosenFrom::Peer);
        if from_peer(&self.model) {
            self.model = choice
                .pick(None)
                .ok()
                .flatten()
                .map(|name| Chosen::new(name, ChosenFrom::Peer));
        }
        if from_peer(&self.effort) {
            let model = self.model.as_ref().map(|m| m.name.as_str());
            let its_own = || {
                let model = model?;
                peer.offers
                    .get(&provider)?
                    .iter()
                    .find(|offered| offered.id.eq_ignore_ascii_case(model))?
                    .default_effort
                    .clone()
            };
            self.effort = choice
                .pick_effort(None)
                .ok()
                .flatten()
                .or_else(its_own)
                .map(|name| Chosen::new(name, ChosenFrom::Peer));
        }
    }

    /// Its owner, or its fallback, moved it to `to` before it started, where `who` runs it
    /// now: a step that runs a model is a squad step or not as `to` is, and the defaults of
    /// the peer it was going to go are dropped until it is sent.
    pub(super) fn moved(&mut self, to: &Target, who: String) {
        self.who = who;
        if !self.runs_model() {
            return;
        }
        let kind = if matches!(to, Target::Squad(_)) {
            "squad"
        } else {
            "model"
        };
        self.kind = kind.to_owned();
        for chosen in [&mut self.model, &mut self.effort] {
            if chosen.as_ref().is_some_and(|c| c.from == ChosenFrom::Peer) {
                *chosen = None;
            }
        }
    }

    /// Takes in `state`, the step's state from `at` (milliseconds, this agent's clock) on: the
    /// peer it runs on, when it started, its attempts, what it waits for, its checks, its pull
    /// request (`pull`: its task knows its pull request), why it failed and how far its
    /// attempt or round got. True when its peer changed.
    fn saw(&mut self, state: &StepState, pull: bool, at: u128) -> bool {
        let before = self.peer.clone();
        let wait = match state {
            StepState::Skipped { .. } => {
                self.kept_work = None;
                None
            }
            StepState::Waiting => {
                self.not_sent();
                None
            }
            StepState::WaitingForPeer { progress } => {
                self.not_sent();
                wait_kind(progress)
            }
            StepState::Running { peer, progress } => {
                // Sent anew, the boss says why it went there (#1943).
                if self.unsent || self.peer.as_ref() != Some(peer) {
                    self.placed = progress
                        .as_ref()
                        .map(|progress| progress.text.trim())
                        .filter(|text| {
                            !text.is_empty() && *text != crate::plan::unstarted_text(peer)
                        })
                        .map(str::to_owned);
                    self.unsent = false;
                }
                // An attempt or round on another peer is another one (#1600).
                if self.peer.as_ref() != Some(peer) {
                    self.so_far = SoFar::default();
                }
                self.peer = Some(peer.clone());
                self.started_ms.get_or_insert(at);
                self.ran |= began(&self.kind, progress.as_ref());
                if let Some(progress) = progress.as_ref().filter(|_| self.runs_model()) {
                    self.attempt = progress.attempt.or(self.attempt);
                    self.attempts = progress.attempts.or(self.attempts);
                }
                if let Some(progress) = progress {
                    self.so_far.saw(progress, self.kind == "pr");
                    self.conflicts = progress.conflicts.or(self.conflicts);
                }
                if self.kind == "approval" {
                    Some("approval")
                } else {
                    progress.as_ref().and_then(wait_kind)
                }
            }
            StepState::Done { peer, evidence, .. } => {
                self.peer = Some(peer.clone());
                self.ended(evidence.as_ref());
                None
            }
            StepState::Failed { peer, evidence, .. } => {
                if let Some(peer) = peer {
                    self.peer = Some(peer.clone());
                }
                self.ended(evidence.as_ref());
                None
            }
            StepState::Cancelled { peer, .. } => {
                if let Some(peer) = peer {
                    self.peer = Some(peer.clone());
                }
                None
            }
        };
        if !matches!(state, StepState::Running { .. }) {
            self.so_far = SoFar::default();
        }
        self.waiting(wait, at);
        self.failure = failure(state, self.kind == "pr");
        if let Some(seen) = &mut self.pull {
            seen.saw(state, pull);
        }
        self.peer != before
    }

    /// It waits to be sent (again): it is on no peer the boss sent it to, so far.
    fn not_sent(&mut self) {
        self.placed = None;
        self.unsent = true;
    }

    /// It waits for `kind` from `at` on (none: for nothing): a wait for something else ends
    /// there, and one for the same thing goes on.
    fn waiting(&mut self, kind: Option<&str>, at: u128) {
        let open = self.waits.last().filter(|w| w.until_ms.is_none());
        if open.map(|w| w.kind.as_str()) == kind {
            return;
        }
        if let Some(last) = self.waits.last_mut().filter(|w| w.until_ms.is_none()) {
            last.until_ms = Some(at);
        }
        if let Some(kind) = kind {
            self.waits.push(StepWait {
                kind: kind.to_owned(),
                since_ms: at,
                until_ms: None,
            });
            if self.waits.len() > MAX_WAITS {
                self.waits.remove(0);
            }
        }
    }

    /// Its agent stopped at `at` while it ran: what it waited for ends there.
    pub(super) fn stopped(&mut self, at: u128) {
        self.waiting(None, at);
    }

    /// It ended with `evidence`: the attempts it made and its checks, as that signed record
    /// has them.
    fn ended(&mut self, evidence: Option<&Evidence>) {
        let Some(evidence) = evidence else {
            return;
        };
        if self.runs_model() && evidence.attempts > 0 {
            self.attempt = Some(evidence.attempts);
        }
        self.checks = evidence
            .checks
            .iter()
            .map(|check| CheckSeen {
                name: check.name.clone(),
                passed: check.passed,
                warning: crate::changed_tests::unmapped_note(check).map(str::to_owned),
                timed_out_to_ci: check.timed_out_for_ci(),
                toolchain: check.toolchain.clone(),
                millis: check.millis,
            })
            .collect();
        self.left_to_ci.clone_from(&evidence.left_to_ci);
        self.left_to_ci_warning
            .clone_from(&evidence.left_to_ci_warning);
        self.not_affected = evidence.not_affected.clone();
    }
}

impl PullSeen {
    /// Where its pull request is once its step is in `state` (`pull`: its task knows the
    /// pull request): merged once the step is done, closed when its step says it was closed
    /// without being merged, else open once known; CI as its agent last said, or passing for
    /// a head its agent found ready to merge.
    fn saw(&mut self, state: &StepState, pull: bool) {
        let closed = match state.finished_pull() {
            Some(finished) => !finished.merged,
            None => {
                matches!(state, StepState::Done { .. } | StepState::Failed { .. })
                    && crate::runs::step_outcome(state, true)
                        .is_some_and(|outcome| outcome.contains("closed without being merged"))
            }
        };
        self.state = match state {
            _ if closed => PullState::Closed,
            StepState::Done { .. } => PullState::Merged,
            _ if pull => PullState::Open,
            _ => PullState::NotOpen,
        };
        if let StepState::Running {
            progress: Some(progress),
            ..
        } = state
        {
            let ready = progress.ready_pull_request.as_ref().map(|_| Ci::Passing);
            if let Some(ci) = progress.ci.or(ready) {
                self.ci = Some(ci);
            }
        }
        if self.state == PullState::NotOpen {
            self.ci = None;
        }
    }
}

/// Shows `state`, plan step task `t`'s state from `at` on, on its card (#1399); `peer` finds a
/// peer by name, whose defaults its card shows once it runs there.
pub(super) fn show_state(
    t: &mut TaskView,
    state: &StepState,
    at: u128,
    peer: impl FnOnce(&str) -> Option<PeerInfo>,
) {
    // The pull request a done pull request step ended with: a reused step's task has it only
    // from this (#2468).
    if t.pull_request
        && let Some(pull) = state.finished_pull()
    {
        t.pull = Some(pull.link());
    }
    if t.pull.is_some() {
        t.card.continuing_pull = None;
    }
    if t.card.saw(state, t.pull.is_some(), at)
        && let Some(info) = t.card.peer.as_deref().and_then(peer)
    {
        t.card.peer_defaults(t.provider, &info);
    }
}

/// The peer plan step `step` names, among `peers`, if it names one that is connected.
pub(super) fn named_peer<'a>(step: &Step, peers: &'a [PeerInfo]) -> Option<&'a PeerInfo> {
    match &step.target {
        Target::Peer(name) => peers.iter().find(|p| p.name == *name),
        _ => None,
    }
}

/// What a step whose peer said `progress` waits for, if it only waits: what its peer says it
/// waits for outside it (GitHub while its pull request's CI runs is CI), else a free task slot
/// there (queued) or its peer to resume.
fn wait_kind(progress: &Progress) -> Option<&'static str> {
    let ci_runs = matches!(progress.ci, Some(Ci::Pending | Ci::NotStarted));
    let kind = match (progress.waiting, progress.phase) {
        (Some(Waiting::Github), _) if ci_runs => "ci",
        (Some(Waiting::Github), _) => "github",
        (Some(Waiting::Merge), _) => "merge",
        (Some(Waiting::Person), _) => "person",
        (Some(Waiting::Signoff), _) => "signoff",
        (Some(Waiting::Retry), _) => "retry",
        (Some(Waiting::Peer), _) => "peer",
        (Some(Waiting::Folder), _) => "folder",
        (Some(Waiting::Holder), _) => "holder",
        (Some(Waiting::Upgrade), _) => "upgrade",
        (Some(Waiting::Other), _) => "other",
        (None, Phase::Queued) => "slot",
        (None, Phase::PeerPaused) => "peer_paused",
        (None, _) => return None,
    };
    Some(kind)
}

/// Why a step that ended as `state` failed, in a line, if it failed: what stopped it, its pull
/// request closed without being merged (`pull_request`: it is a pull request step), the
/// checks that failed unless its own answer failed it, or else the first line of its error.
fn failure(state: &StepState, pull_request: bool) -> Option<String> {
    let StepState::Failed {
        error,
        evidence,
        machine_stop,
        judged,
        ..
    } = state
    else {
        return None;
    };
    if let Some(why) = machine_stop {
        // Redacted before it is cut, so no part of a secret that redaction no longer
        // recognizes is left: the lead's reads give this line (see `develop::reads`).
        return Some(clip(&crate::runs::one_line(&crate::redact::redact(why).0)));
    }
    if pull_request
        && let Some(outcome) = crate::runs::step_outcome(state, true)
            .filter(|outcome| outcome.starts_with("pull request"))
    {
        return Some(outcome);
    }
    // Its answer failed it, whatever its checks said (#4569): its error says why.
    let failed: Vec<&str> = evidence
        .iter()
        .filter(|_| judged.is_none())
        .flat_map(|e| &e.checks)
        .filter(|check| !check.passed)
        .map(|check| check.name.as_str())
        .collect();
    match failed.as_slice() {
        [] => {}
        [one] => return Some(format!("check {one} failed")),
        many => return Some(format!("checks {} failed", many.join(", "))),
    }
    let line = error
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("it failed");
    Some(clip(line))
}

/// `text` cut to [`MAX_FAILURE`] characters, ending with an ellipsis if it was longer.
fn clip(text: &str) -> String {
    if text.chars().count() <= MAX_FAILURE {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(MAX_FAILURE - 1).collect();
    cut.push('…');
    cut
}

/// What the plan view shows of a step's plan as a whole, on each of its steps: what it is
/// about, when it started and ended, and its `wait:` lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PlanRunView {
    /// What it is about, in a line (see [`crate::plan::waits::plan_title`]), as the Plans view
    /// names it (#1499); none for a team run this agent leads.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) title: String,
    /// The immediate predecessor of an automatic resume, even if its tasks are gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) resumes_plan: Option<u64>,
    /// When it started, and when it ended (none while it runs), by this agent's clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) started_ms: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) ended_ms: Option<u128>,
    /// Its `wait:` lines, then the waits its owner added (Run after it), each as it stands.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) waits: Vec<WaitLine>,
    /// Its priority (#1839): as its owner last set it, else as its `priority:` line says; none
    /// here is normal.
    #[serde(default, skip_serializing_if = "crate::plan::Priority::is_normal")]
    pub(super) priority: crate::plan::Priority,
    /// The `P0` issue it was drafted from, which the boss took (#1879, Fix main first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) p0_issue: Option<crate::fix_main::hold::PlanIssue>,
    /// What its owner can do to it as a whole now (#5226, see
    /// [`crate::plan::plan_actions`]); none once it has ended.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) actions: Vec<crate::plan::PlanAction>,
}

impl PlanRunView {
    /// A plan's that starts at `at` and waits for `waits` (none for a run that resumes
    /// another): none of them looked at yet.
    pub(super) fn starting(at: u128, waits: &[Wait]) -> Self {
        let paused = Paused {
            waits: waits.iter().cloned().map(WaitOn::new).collect(),
            ..Paused::default()
        };
        Self {
            title: String::new(),
            resumes_plan: None,
            started_ms: Some(at),
            ended_ms: None,
            waits: wait_lines(waits, &paused, |_| None, |_| None),
            priority: crate::plan::Priority::default(),
            p0_issue: None,
            actions: Vec::new(),
        }
    }

    /// Plan `plan`'s, which starts at `at`: what it is about, its priority, and its `wait:`
    /// lines, none of them looked at yet.
    pub(super) fn of(plan: &Plan, at: u128) -> Self {
        Self {
            title: crate::plan::waits::plan_title(plan),
            priority: plan.priority(),
            ..Self::starting(at, &plan.waits)
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A `wait:` line of a plan, as the plan view shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct WaitLine {
    /// What it waits for: `#12`, `owner/repo#12` or `plan 7`.
    pub(super) wait: Wait,
    pub(super) state: WaitState,
    /// What its card says of it.
    pub(super) text: String,
    /// For a wait for an overlap that ended before the plan it was for did: why (#4172).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) why: Option<String>,
    /// For an issue (or pull request): whether GitHub said it's open; none until asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) open: Option<bool>,
    /// While the plan waits for it: the plan running here that works on it, and how far that
    /// plan is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) by: Option<PlanSeen>,
    /// The specific task following a pull request, including a stopped task whose
    /// plan is no longer among the running plans.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub(super) work: Option<Box<crate::plan::waits::WaitWork>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum WaitState {
    /// The plan waits for it.
    Waiting,
    /// What it waits for failed, or was closed as not planned: the plan waits for its owner.
    Blocked,
    /// It was met.
    Met,
    /// Its owner started the plan without waiting for it, or cleared it as not a real overlap
    /// (#2346).
    Dropped,
}

/// A plan running here, and how far it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PlanSeen {
    pub(super) plan: u64,
    pub(super) title: String,
    /// Its steps, and how many are done and how many failed.
    pub(super) steps: usize,
    pub(super) done: usize,
    pub(super) failed: usize,
}

/// A plan's wait lines: the waits it was started with (`asked`), then those `paused` adds,
/// each waiting or waiting for its owner as `paused` says, met (or, for an overlap, ended before
/// the plan waited for did, with why, #4172), cleared as not a real overlap
/// (#2346), or else dropped. `open` says whether an issue is open as GitHub last said, and `by`
/// the plan that works on what a wait the plan still waits for waits for.
pub(super) fn wait_lines(
    asked: &[Wait],
    paused: &Paused,
    open: impl Fn(&Wait) -> Option<bool>,
    by: impl Fn(&Wait) -> Option<PlanSeen>,
) -> Vec<WaitLine> {
    let mut all: Vec<&Wait> = Vec::new();
    let added = paused
        .waits
        .iter()
        .map(|on| &on.wait)
        .chain(&paused.met)
        .chain(paused.not_overlaps.iter().map(|on| &on.wait))
        .chain(paused.released_waits.iter().map(|release| &release.wait));
    for wait in asked.iter().chain(added) {
        if !all.contains(&wait) {
            all.push(wait);
        }
    }
    all.into_iter()
        .map(|wait| {
            let on = paused
                .waits
                .iter()
                .find(|on| on.wait == *wait && !paused.cleared(wait));
            let why = match on {
                Some(_) => None,
                None => paused.settled_by(wait),
            };
            let (state, text) = match on {
                Some(on) if on.blocked => (WaitState::Blocked, on.text.clone()),
                Some(on) => (WaitState::Waiting, on.text.clone()),
                None if paused.met.contains(wait) => (
                    WaitState::Met,
                    match why {
                        Some(why) => format!("No longer waits for {wait}: {why}"),
                        None => format!("{wait} is done"),
                    },
                ),
                None if paused.cleared(wait) => (
                    WaitState::Dropped,
                    format!("No longer waits for {wait}: not a real overlap"),
                ),
                None => (
                    WaitState::Dropped,
                    format!("Started without waiting for {wait}"),
                ),
            };
            let is_open = match wait {
                Wait::Plan(_) => None,
                Wait::Issue(_) if state == WaitState::Met => Some(false),
                Wait::Issue(_) => open(wait),
            };
            WaitLine {
                wait: wait.clone(),
                state,
                text,
                why: why.map(str::to_owned),
                open: is_open,
                by: on.and_then(|_| by(wait)),
                work: None,
            }
        })
        .collect()
}

/// Plan `running`, and how far its steps are among `tasks`.
pub(super) fn plan_seen(running: &crate::plan::waits::Running, tasks: &[TaskView]) -> PlanSeen {
    let steps: Vec<&TaskView> = tasks
        .iter()
        .filter(|t| t.plan == Some(running.plan))
        .collect();
    let count = |status: &str| steps.iter().filter(|t| t.status == status).count();
    PlanSeen {
        plan: running.plan,
        title: running.title.clone(),
        steps: steps.len(),
        done: count("done"),
        failed: count("failed"),
    }
}

/// Follow a particular pull across resumes, or the plan an overlap waits for.
/// For a whole plan, show a step holding it up before one still making progress.
/// `frozen` says whether every merge is held, `settling` names the plans whose run ended but
/// whose resume isn't known yet, and `resumes` says whether a saved run is still resumed.
#[allow(clippy::too_many_arguments)]
pub(super) fn follow_work(
    line: &mut WaitLine,
    waiting_plan: u64,
    host: &str,
    repo: Option<&str>,
    tasks: &[TaskView],
    running: &[crate::plan::waits::Running],
    frozen: bool,
    settling: &[u64],
    resumes: impl Fn(&str) -> bool,
) {
    use crate::plan::waits::{WaitWork, pull_stuck};
    use crate::resume::retries::RetryKind;

    if line.state != WaitState::Waiting {
        return;
    }
    let whole_plan = matches!(line.wait, Wait::Plan(_));
    // A sign-off asked for while the pull request step still runs doesn't run after it, so it
    // holds the merge. One that ended without approval holds it until its owner steps in.
    let signoff_due = |plan: u64| {
        tasks.iter().filter(|t| t.plan == Some(plan)).any(|t| {
            matches!(t.approval_wait, Some(ApprovalWait::Answer { owner: true }))
                || (t.approval && t.finished() && t.status != "done")
        })
    };
    let no_resume = |plan: u64, t: &TaskView| {
        let why = match t.status {
            "failed" => "The step failed with no resume",
            "cancelled" => "The step was cancelled with no resume",
            "skipped" => "The step was skipped with no resume",
            _ => return None,
        };
        // While its run goes on, only the plan's failed steps say what follows it, a moment
        // after they end.
        let mut retries = tasks
            .iter()
            .filter(|t| t.plan == Some(plan))
            .filter_map(|t| t.retry.as_ref())
            .peekable();
        let unknown = retries.peek().is_none() && running.iter().any(|r| r.plan == plan);
        let coming = settling.contains(&plan)
            || retries.any(|r| r.kind != RetryKind::Offer)
            || t.run.as_deref().map_or(unknown, &resumes);
        (!coming).then_some(why)
    };
    // As in ui/task-groups.js: a step waiting for the peer that holds its branch (#4013), or for
    // its peer's upgrade (#4163), goes on by itself.
    let peer_away = |t: &TaskView| {
        t.status == "waiting"
            && t.progress.as_ref().is_some_and(|p| {
                p.phase == Phase::PeerPaused
                    && !matches!(p.waiting, Some(Waiting::Holder | Waiting::Upgrade))
            })
    };
    let Some((plan, step, task, pull, why)) = tasks
        .iter()
        .filter(|t| t.plan != Some(waiting_plan))
        .filter_map(|t| {
            let (plan, step) = (t.plan?, t.step.as_ref()?);
            let pull = t.pull.as_ref().or(t.card.continuing_pull.as_ref());
            if whole_plan {
                if line.by.as_ref()?.plan != plan || (t.finished() && t.status != "failed") {
                    return None;
                }
            } else if !t.pull_request || !line.wait.matches_pull(host, repo, pull?) {
                return None;
            }
            let why = if matches!(t.approval_wait, Some(ApprovalWait::Answer { owner: true })) {
                Some("Waiting for a sign-off")
            } else {
                let held = frozen || t.paused.merge.is_some();
                let ended = no_resume(plan, t);
                pull_stuck(t.progress.as_ref(), held, signoff_due(plan), ended).or_else(|| {
                    if t.finished() {
                        None
                    } else if t.paused.plan.is_some() {
                        Some("The plan is paused")
                    } else if t.paused.step.is_some() {
                        Some("The step is paused")
                    } else {
                        peer_away(t).then_some("The step is waiting for its peer")
                    }
                })
            };
            Some((plan, step, t, pull, why))
        })
        .max_by_key(|(plan, _, t, pull, why)| {
            (
                whole_plan && why.is_some(),
                !t.finished(),
                *plan,
                t.status == "running",
                pull.is_some(),
            )
        })
    else {
        return;
    };
    if task.status == "done" {
        return;
    }
    let status = task
        .progress
        .as_ref()
        .map(|p| p.needs.as_ref().map_or(&p.text, |n| &n.cause))
        .filter(|text| !text.is_empty())
        .or(task.card.failure.as_ref())
        .cloned()
        .unwrap_or_else(|| task.state().word().to_owned());
    line.by = running
        .iter()
        .find(|r| r.plan == plan)
        .map(|r| plan_seen(r, tasks));
    line.work = Some(Box::new(WaitWork {
        plan,
        task: task.id,
        step: step.clone(),
        pull: pull.filter(|_| whole_plan).map(|p| p.number),
        running: task.status == "running" && why.is_none(),
        resumes_plan: task.plan_run.resumes_plan,
        peer: task.peer_and_folder().0.to_owned(),
        status,
        stuck: why.is_some(),
        why,
    }));
}

/// The issues plan `written` works on: the one its run is tracked on (`track: #N`), those its
/// steps name (`issue=`), and `tracked`, those its run and steps are tracked on, but for a run
/// tracked in Azure Boards (#1891), whose work item and Tasks there are no GitHub issues. A
/// bare number is in `repo`, its tracker repository, where known.
pub(super) fn plan_issues<'a>(
    written: &Plan,
    repo: Option<&str>,
    tracked: impl Iterator<Item = &'a crate::tracker::IssueRef>,
) -> Vec<NamedIssue> {
    let in_repo = |issue: &NamedIssue| match (issue.repo(), repo) {
        (None, Some(repo)) => NamedIssue::Qualified {
            repo: repo.to_owned(),
            number: issue.number(),
        },
        _ => issue.clone(),
    };
    let named = written
        .run_issue()
        .into_iter()
        .chain(written.steps.iter().filter_map(|s| s.issue.as_ref()))
        .map(in_repo);
    let tracked = tracked
        .filter(|issue| !crate::tracker::is_work_item_url(&issue.url))
        .map(|issue| match issue_repo(&issue.url) {
            Some(repo) => NamedIssue::Qualified {
                repo,
                number: issue.number,
            },
            None => NamedIssue::Local(issue.number),
        });
    let mut issues: Vec<NamedIssue> = Vec::new();
    for issue in named.chain(tracked) {
        if !issues.contains(&issue) {
            issues.push(issue);
        }
    }
    issues
}

/// The repository of an issue's link (`https://github.com/owner/repo/issues/N`).
pub(super) fn issue_repo(url: &str) -> Option<String> {
    let (_, address) = url.split_once("://")?;
    let (_, path) = address.split_once('/')?;
    let (repo, _) = path.rsplit_once("/issues/")?;
    crate::github::valid_repo_slug(repo).then(|| repo.to_owned())
}

/// Shows plan `plan`'s wait lines on its steps' tasks, where they changed.
pub(super) fn show_waits(shared: &Shared, plan: u64, lines: &[WaitLine]) {
    let ids: Vec<u64> = shared
        .plans
        .lock()
        .unwrap()
        .get(&plan)
        .map(|control| control.steps.values().copied().collect())
        .unwrap_or_default();
    for id in ids {
        let unchanged = shared
            .tasks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.id == id)
            .is_none_or(|t| t.plan_run.waits == lines);
        if !unchanged {
            shared.update_task(id, |t| t.plan_run.waits = lines.to_vec());
        }
    }
}

/// Shows plan `plan`'s wait lines as it ends, as `paused` says: whether each issue is open, and
/// the plan that works on it, as last shown.
pub(super) fn show_last_waits(shared: &Shared, plan: u64, asked: &[Wait], paused: &Paused) {
    let shown: Vec<WaitLine> = {
        let tasks = shared.tasks.lock().unwrap();
        let task = tasks.iter().find(|t| t.plan == Some(plan));
        task.map(|t| t.plan_run.waits.clone()).unwrap_or_default()
    };
    let last = |wait: &Wait| shown.iter().find(|line| line.wait == *wait);
    let lines = wait_lines(
        asked,
        paused,
        |wait| last(wait)?.open,
        |wait| last(wait)?.by.clone(),
    );
    show_waits(shared, plan, &lines);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{CheckResult, EvidenceKind};
    use crate::models::{ModelChoice, Offered};
    use crate::protocol::ReadyPullRequest;
    use crate::pulls::retry::PullRef;

    fn chosen(name: &str, from: &str) -> Value {
        json!({ "name": name, "from": from, "default": from != "step" })
    }

    /// A peer whose owner set claude-opus-5.5 as its Copilot default, with no effort, and
    /// whose account offers it and gpt-5.1-mini, each with its own effort.
    fn peer_with_models(name: &str) -> PeerInfo {
        let offered = |id: &str, effort: &str| Offered {
            id: id.into(),
            name: id.into(),
            efforts: vec!["low".into(), "max".into()],
            default_effort: Some(effort.into()),
            ..Offered::default()
        };
        PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: Vec::new(),
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: BTreeMap::from([(
                Provider::Copilot,
                ModelChoice {
                    default: Some("claude-opus-5.5".into()),
                    ..ModelChoice::default()
                },
            )]),
            offers: BTreeMap::from([(
                Provider::Copilot,
                vec![
                    offered("claude-opus-5.5", "max"),
                    offered("gpt-5.1-mini", "low"),
                ],
            )]),
            refusals: Vec::new(),
        }
    }

    fn done(output: &str) -> StepState {
        StepState::Done {
            peer: "w".into(),
            output: output.into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    fn check(name: &str, passed: bool, millis: u64) -> CheckResult {
        CheckResult {
            name: name.into(),
            command: format!("cargo {name}"),
            exit_code: Some(i32::from(!passed)),
            passed,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis,
            output: String::new(),
            cost: None,
        }
    }

    /// A step's card says what kind of step it is and who runs it, and its model and effort
    /// as they resolve, each with where it comes from: the step's own, the plan's default,
    /// its agent's model, then its peer's default (for a squad step, once a member has it).
    #[test]
    fn a_steps_card_says_what_runs_it_and_where_its_model_and_effort_come_from() {
        let plan = Plan::parse(
            "model: gpt-5.1\neffort: high\n\
             impl @worker:app verify=test attempts=3 Fix it\n\
             review after impl #qa:app model=claude-sonnet-5.5 effort=low Check it\n\
             ok after review approve @me Sign it off\n\
             ship after ok pr @worker:app Open it",
        )
        .unwrap();
        let cards: Vec<Value> = plan
            .steps
            .iter()
            .map(|step| {
                let mut card = step_view(1, 1, step, None).card;
                card.choose(step, &plan, Some(step), None);
                serde_json::to_value(card).unwrap()
            })
            .collect();
        assert_eq!(
            cards[0],
            json!({
                "kind": "model", "who": "@worker:app", "attempts": 3,
                "model": chosen("gpt-5.1", "plan"), "effort": chosen("high", "plan"),
            })
        );
        assert_eq!(
            cards[1],
            json!({
                "kind": "squad", "who": "#qa:app", "attempts": 1,
                "model": chosen("claude-sonnet-5.5", "step"), "effort": chosen("low", "step"),
            })
        );
        // A sign-off and a pull request step run no model.
        assert_eq!(cards[2], json!({ "kind": "approval", "who": "@me" }));
        assert_eq!(
            cards[3],
            json!({ "kind": "pr", "who": "@worker:app", "pull": { "state": "not_open" } })
        );

        let plan = Plan::parse(
            "docs @worker:app agent=writer Write the docs\n\
             test @worker:app Run the tests\n\
             more #qa:app Check more",
        )
        .unwrap();
        let peer = peer_with_models("worker");
        let shown = |card: &StepCard| {
            let card = serde_json::to_value(card).unwrap();
            (card["model"].clone(), card["effort"].clone())
        };
        // Its agent names gpt-5.1-mini: the step as prepared to run has it.
        let mut ready = plan.steps[0].clone();
        ready.model = Some("gpt-5.1-mini".into());
        let mut docs = step_view(1, 1, &plan.steps[0], None).card;
        docs.choose(&plan.steps[0], &plan, Some(&ready), Some(&peer));
        assert_eq!(
            shown(&docs),
            (chosen("gpt-5.1-mini", "agent"), chosen("low", "peer"))
        );
        let mut test = step_view(2, 1, &plan.steps[1], None).card;
        test.choose(&plan.steps[1], &plan, Some(&plan.steps[1]), Some(&peer));
        assert_eq!(
            shown(&test),
            (chosen("claude-opus-5.5", "peer"), chosen("max", "peer"))
        );
        let mut more = step_view(3, 1, &plan.steps[2], None);
        more.card
            .choose(&plan.steps[2], &plan, Some(&plan.steps[2]), None);
        assert_eq!(shown(&more.card), (Value::Null, Value::Null));
        let running = StepState::Running {
            peer: "worker".into(),
            progress: None,
        };
        let found = |name: &str| (name == "worker").then(|| peer.clone());
        show_state(&mut more, &running, 1_000, found);
        assert_eq!(
            shown(&more.card),
            (chosen("claude-opus-5.5", "peer"), chosen("max", "peer"))
        );
        assert_eq!(more.card.peer.as_deref(), Some("worker"));
        // Moved to a squad before it started: what the peer it was going to would use goes.
        let mut moved = test.clone();
        moved.moved(&Target::Squad("qa".into()), "#qa:app".into());
        assert_eq!(moved.kind, "squad");
        assert_eq!(moved.who, "#qa:app");
        assert_eq!(shown(&moved), (Value::Null, Value::Null));
    }

    #[test]
    fn the_signed_changed_result_keeps_unmapped_tests_on_the_card() {
        let id = iroh::SecretKey::generate().public();
        let mut evidence = Evidence::new(EvidenceKind::Task, "worker", id, id, 1);
        let note = "Not run: the tests in `tests/x/y.rs`, which no Cargo target is known to hold.";
        for passed in [true, false] {
            let mut result = check("changed", passed, 400);
            result.output = format!("Ran the 1 test ...\n{note}");
            evidence.checks = vec![result, check("fmt", true, 10)];
            let mut card = StepCard::default();
            card.ended(Some(&evidence));
            let checks = json!(card.checks);
            assert_eq!(checks[0]["warning"], note);
            assert_eq!(checks[0]["passed"], passed);
            assert!(checks[1].get("warning").is_none());
        }
        evidence.checks.clear();
        evidence.left_to_ci = vec!["changed".into()];
        evidence.left_to_ci_warning = Some(note.into());
        let mut card = StepCard::default();
        card.ended(Some(&evidence));
        let card = json!(card);
        assert_eq!(card["left_to_ci"], json!(["changed"]));
        assert_eq!(card["left_to_ci_warning"], note);
    }

    #[test]
    fn the_card_keeps_the_workers_versions_and_the_ci_rounds_release() {
        let key = iroh::SecretKey::generate();
        let id = key.public();
        let mut evidence = Evidence::new(EvidenceKind::Task, "worker", id, id, 1);
        let mut result = check("clippy", true, 4_000);
        result.toolchain = Some(crate::toolchain::Versions::parse(
            "rustc 1.100.1 (abc 2026-11-20)\n",
            "clippy 0.1.100 (abc 2026-11-20)\n",
        ));
        let log = crate::step_activity::AttemptLog::new(Some("CI fix 1 of 2".into()), Some(1));
        let note = crate::pulls::ci::rust::difference("1.101.0", "1.100.1").unwrap();
        log.set_ci_rustc("1.101.0", &note);
        log.check(&result, "passed");
        let dir = tempfile::tempdir().unwrap();
        let activity = crate::step_activity::RunActivity::open(dir.path(), "run", None);
        activity.saw("ship", Some("worker"), log.snapshot());
        evidence.checks.push(result);
        evidence.left_to_ci.push("test".into());
        let signed = evidence.sign("ok", &key);
        signed.verify_record().unwrap();
        assert!(signed.summary().contains("rustc 1.100.1, clippy 0.1.100"));
        let mut card = StepCard::default();
        card.ended(Some(&signed));
        card.activity =
            crate::step_activity::RunActivity::open(dir.path(), "run", None).view("ship");
        let card = json!(card);
        let versions = json!({ "rustc": "1.100.1", "clippy": "0.1.100" });
        assert_eq!(card["checks"][0]["toolchain"], versions);
        assert_eq!(card["left_to_ci"], json!(["test"]));
        assert_eq!(card["activity"]["latest"][0]["toolchain"], versions);
        assert_eq!(card["activity"]["rounds"][0]["ci_rustc"], "1.101.0");
        assert_eq!(card["activity"]["rounds"][0]["rust_note"], note);
    }

    /// Issue #2884: a step's card keeps the checks its signed record has as not affected by its
    /// change apart from those that ran, each with why: a forced check that ran shows as passed
    /// like any other.
    #[test]
    fn a_steps_card_keeps_its_checks_not_affected_apart_from_those_that_ran() {
        let plan = Plan::parse("docs @w1:app verify=changed force=clippy Write the docs").unwrap();
        let mut task = step_view(1, 1, &plan.steps[0], None);
        let id = iroh::SecretKey::generate().public();
        let mut evidence = Evidence::new(EvidenceKind::Task, "w1", id, id, 1);
        evidence.attempts = 1;
        evidence.checks = vec![check("clippy", true, 4_000)];
        evidence.not_affected = vec![NotAffected {
            name: "changed".into(),
            why: "Markdown only".into(),
        }];
        let mut done = done("Wrote the docs.");
        if let StepState::Done { evidence: e, .. } = &mut done {
            *e = Some(evidence);
        }
        show_state(&mut task, &done, 9_000, |_: &str| None::<PeerInfo>);
        let card = serde_json::to_value(&task.card).unwrap();
        assert_eq!(
            card["checks"],
            json!([{ "name": "clippy", "passed": true, "millis": 4000 }])
        );
        assert_eq!(
            card["not_affected"],
            json!([{ "name": "changed", "why": "Markdown only" }])
        );
    }

    /// A step's card follows its run: the peer it runs on, when it started, the attempt it is
    /// on, each wait with since and until when, then its checks and why it failed.
    #[test]
    fn a_steps_card_follows_its_run_with_the_times_of_its_waits_its_checks_and_its_failure() {
        let plan = Plan::parse("build #qa:app verify=test,lint attempts=2 Build it").unwrap();
        let none = |_: &str| None::<PeerInfo>;
        let running = |peer: &str, progress: Progress| StepState::Running {
            peer: peer.into(),
            progress: Some(progress),
        };
        let attempt = |n, phase, text: &str| Progress {
            attempt: Some(n),
            attempts: Some(2),
            ..Progress::new(phase, text)
        };
        let mut task = step_view(1, 1, &plan.steps[0], None);
        let sent = Progress::new(Phase::Queued, crate::plan::unstarted_text("w1"));
        show_state(&mut task, &running("w1", sent), 1_000, none);
        let queued = Progress::new(Phase::Queued, "waiting for a free slot (1 task ahead)");
        show_state(&mut task, &running("w1", queued), 1_000, none);
        let model = attempt(1, Phase::Running, "the model is working");
        show_state(&mut task, &running("w1", model), 4_000, none);
        let checking = attempt(1, Phase::Checking, "running check lint");
        show_state(&mut task, &running("w1", checking), 6_000, none);
        let again = attempt(2, Phase::Running, "the model is working");
        show_state(&mut task, &running("w1", again), 8_000, none);
        assert_eq!(task.card.attempt, Some(2));
        let id = iroh::SecretKey::generate().public();
        let mut evidence = Evidence::new(EvidenceKind::Task, "w1", id, id, 1);
        evidence.attempts = 2;
        evidence.checks = vec![check("test", true, 3_000), check("lint", false, 500)];
        let failed = StepState::Failed {
            peer: Some("w1".into()),
            error: "I changed it.\n\nAttempt 2 of 2, after these checks failed: lint".into(),
            evidence: Some(evidence),
            verified: true,
            model: Some("gpt-5.1 (high reasoning)".into()),
            note: None,
            machine_stop: None,
            judged: None,
        };
        show_state(&mut task, &failed, 20_000, none);
        assert_eq!(
            serde_json::to_value(&task.card).unwrap(),
            json!({
                "kind": "squad", "who": "#qa:app", "peer": "w1",
                "attempt": 2, "attempts": 2, "started_ms": 1000,
                "waits": [{ "kind": "slot", "since_ms": 1000, "until_ms": 4000 }],
                "checks": [
                    { "name": "test", "passed": true, "millis": 3000 },
                    { "name": "lint", "passed": false, "millis": 500 },
                ],
                "failure": "check lint failed",
            })
        );

        // Held while the peer it goes to is paused, sent to another, then stopped by the
        // machine: why, in its words.
        let mut task = step_view(2, 1, &plan.steps[0], None);
        let paused = StepState::WaitingForPeer {
            progress: Progress::new(Phase::PeerPaused, "w2 is paused"),
        };
        show_state(&mut task, &paused, 1_000, none);
        assert_eq!(task.card.started_ms, None, "it didn't start yet");
        let model = attempt(1, Phase::Running, "the model is working");
        show_state(&mut task, &running("w1", model), 3_000, none);
        let stopped = StepState::Failed {
            peer: Some("w1".into()),
            error: "the peer w1 stopped\n\nThe model had changed two files.".into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: Some("w1 stopped   before it finished\nthe task".into()),
            judged: None,
        };
        show_state(&mut task, &stopped, 9_000, none);
        let card = serde_json::to_value(&task.card).unwrap();
        assert_eq!(card["started_ms"], 3000);
        assert_eq!(
            card["waits"],
            json!([{ "kind": "peer_paused", "since_ms": 1000, "until_ms": 3000 }])
        );
        assert_eq!(card["failure"], "w1 stopped before it finished the task");
        assert_eq!(card["attempt"], 1);
        // Without a machine's stop or failed checks, it is the first line of the error.
        let unsent = StepState::failed(None, "\n  alice isn't connected  \nmore".into());
        assert_eq!(
            failure(&unsent, false).as_deref(),
            Some("alice isn't connected")
        );
        // A sign-off waits for its approver's answer once asked.
        let plan = Plan::parse("ok approve @carol Sign it off").unwrap();
        let mut signoff = step_view(3, 1, &plan.steps[0], None);
        let asked = StepState::Running {
            peer: "carol".into(),
            progress: None,
        };
        show_state(&mut signoff, &asked, 2_000, none);
        show_state(&mut signoff, &done("Approved by carol"), 7_000, none);
        assert_eq!(
            serde_json::to_value(&signoff.card).unwrap()["waits"],
            json!([{ "kind": "approval", "since_ms": 2000, "until_ms": 7000 }])
        );
    }

    /// #4569: a step its own answer failed says its model's reason, though a check failed too.
    #[test]
    fn a_step_its_answer_failed_shows_the_models_reason_not_its_failed_check() {
        let id = iroh::SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w1", id, id, 1);
        signed.checks = vec![check("test", false, 500)];
        let mut failed =
            StepState::failed(Some("w1".into()), "Not done: no access to the feed".into());
        if let StepState::Failed { evidence, .. } = &mut failed {
            *evidence = Some(signed);
        }
        let shown = failure(&failed, false);
        assert_eq!(shown.as_deref(), Some("check test failed"));
        let judged = failed.judged_on(Some("NOT DONE: no access to the feed".into()));
        let shown = failure(&judged, false);
        assert_eq!(shown.as_deref(), Some("Not done: no access to the feed"));
    }

    /// A step's card keeps what the boss said when it sent the step where it runs (#1943): a
    /// queued step moved off a member whose connection dropped, a pinned step moved to a squad
    /// once its peer stayed away, a member skipped before its usual absence, and a step run
    /// again with more time after its timeout cancelled it while it merged. Its peer's own
    /// progress doesn't replace it; waiting to be sent again drops it.
    #[test]
    fn a_steps_card_keeps_why_the_boss_sent_it_where_it_runs() {
        let plan = Plan::parse("build #qa:app Build it\nfix @w1:app Fix it").unwrap();
        let none = |_: &str| None::<PeerInfo>;
        let running = |peer: &str, phase, text: &str| StepState::Running {
            peer: peer.into(),
            progress: Some(Progress::new(phase, text)),
        };
        let placed = |task: &TaskView| task.card.placed.clone();

        // Sent to w1 with nothing more to say, then queued there: nothing to keep.
        let mut task = step_view(1, 1, &plan.steps[0], None);
        let sent = crate::plan::unstarted_text("w1");
        show_state(&mut task, &running("w1", Phase::Queued, &sent), 1_000, none);
        let slot = "waiting for a free slot (1 task ahead)";
        show_state(&mut task, &running("w1", Phase::Queued, slot), 2_000, none);
        assert_eq!(placed(&task), None);
        // Its connection dropped before it started: moved to w2, which works on it, and it
        // ends there.
        let moved = "moved here: w1: its connection dropped before the step started there";
        show_state(&mut task, &running("w2", Phase::Queued, moved), 3_000, none);
        let working = "the model is working";
        show_state(
            &mut task,
            &running("w2", Phase::Running, working),
            4_000,
            none,
        );
        assert_eq!(placed(&task).as_deref(), Some(moved));
        show_state(&mut task, &done("Built it"), 5_000, none);
        assert_eq!(placed(&task).as_deref(), Some(moved));
        assert_eq!(serde_json::to_value(&task.card).unwrap()["placed"], moved);

        // Pinned to w1, which stays away: it waits, then moves to the folder's squad.
        let mut pinned = step_view(2, 1, &plan.steps[1], None);
        let away = StepState::WaitingForPeer {
            progress: Progress::new(
                Phase::PeerPaused,
                "w1 is not connected; it moves to #any if w1 stays away for 10 minutes",
            ),
        };
        show_state(&mut pinned, &away, 1_000, none);
        assert_eq!(placed(&pinned), None);
        let moved = "moved here: w1 stayed away for 10 minutes, so it moved to #any: w1 is not \
                     connected";
        show_state(
            &mut pinned,
            &running("w2", Phase::Running, moved),
            2_000,
            none,
        );
        show_state(
            &mut pinned,
            &running("w2", Phase::Running, working),
            3_000,
            none,
        );
        assert_eq!(placed(&pinned).as_deref(), Some(moved));

        // A member skipped before its usual absence, with the boss's other notes.
        let mut skipped = step_view(3, 1, &plan.steps[0], None);
        let why = "on w2: w1 skipped: it is usually away 00:20–06:00 (6 of the last 7 days), \
                   which starts in 50 min, and this step should take about 1 h 10 min";
        show_state(
            &mut skipped,
            &running("w2", Phase::Queued, why),
            1_000,
            none,
        );
        show_state(
            &mut skipped,
            &running("w2", Phase::Running, working),
            2_000,
            none,
        );
        assert_eq!(placed(&skipped).as_deref(), Some(why));

        // Its timeout cancelled it while it merged: it waits, then runs again on the same
        // peer with more time.
        let mut resumed = step_view(4, 1, &plan.steps[1], None);
        let sent = StepState::Running {
            peer: "w1".into(),
            progress: None,
        };
        show_state(&mut resumed, &sent, 1_000, none);
        show_state(
            &mut resumed,
            &running("w1", Phase::Running, working),
            2_000,
            none,
        );
        show_state(&mut resumed, &StepState::Waiting, 3_000, none);
        assert_eq!(placed(&resumed), None);
        let again = "run again with timeout=4h: its timeout=2h cancelled it while it merged its \
                     base branch";
        show_state(
            &mut resumed,
            &running("w1", Phase::Running, again),
            4_000,
            none,
        );
        show_state(
            &mut resumed,
            &running("w1", Phase::Running, working),
            5_000,
            none,
        );
        assert_eq!(placed(&resumed).as_deref(), Some(again));
        // Held again before it is sent: it is nowhere the boss sent it.
        show_state(&mut resumed, &StepState::Waiting, 6_000, none);
        assert_eq!(placed(&resumed), None);
    }

    /// A pull request step's card says whether its pull request is open yet, how CI stands on
    /// its head as its agent says (or passing once its agent found it ready), and whether it
    /// merged or was closed without being merged; its waits for CI, a person, GitHub and the
    /// merge each with since and until when.
    #[test]
    fn a_pull_request_steps_card_says_if_it_is_open_how_its_ci_stands_and_if_it_merged() {
        let plan = Plan::parse("make @w:app Make it\nship after make pr @w:app Open it").unwrap();
        let none = |_: &str| None::<PeerInfo>;
        let pull = PullRef {
            number: 12,
            url: "https://github.com/acme/app/pull/12".into(),
        };
        let open = |ci: Option<Ci>, waiting| StepState::Running {
            peer: "w".into(),
            progress: Some(Progress {
                pull: Some(pull.clone()),
                ci,
                waiting: Some(waiting),
                ..Progress::new(Phase::PullRequest, "pull request #12: waiting")
            }),
        };
        let shown = |t: &TaskView| serde_json::to_value(&t.card).unwrap()["pull"].clone();
        let mut task = step_view(2, 1, &plan.steps[1], None);
        assert_eq!(shown(&task), json!({ "state": "not_open" }));
        // The boss sends it, with nothing more to say; then its peer opens it.
        let sent = StepState::Running {
            peer: "w".into(),
            progress: None,
        };
        show_state(&mut task, &sent, 1_000, none);
        let opening = StepState::Running {
            peer: "w".into(),
            progress: Some(Progress::new(
                Phase::PullRequest,
                "opening the pull request",
            )),
        };
        show_state(&mut task, &opening, 1_000, none);
        assert_eq!(shown(&task), json!({ "state": "not_open" }));
        // As apply_state takes it from the step's progress.
        task.pull = Some(pull.clone());
        let polls = [
            (Ci::Pending, Waiting::Github, 2_000, "pending"),
            (Ci::Failing, Waiting::Person, 4_000, "failing"),
            (Ci::Passing, Waiting::Github, 6_000, "passing"),
        ];
        for (ci, waiting, at, said) in polls {
            show_state(&mut task, &open(Some(ci), waiting), at, none);
            assert_eq!(shown(&task), json!({ "state": "open", "ci": said }));
        }
        // Its agent doesn't say how CI stands, but found the head ready to merge.
        let ready = StepState::Running {
            peer: "w".into(),
            progress: Some(Progress {
                pull: Some(pull.clone()),
                waiting: Some(Waiting::Merge),
                ready_pull_request: Some(ReadyPullRequest {
                    url: pull.url.clone(),
                    number: 12,
                    head: "c".repeat(40),
                    base: "main".into(),
                    base_commit: "b".repeat(40),
                    without_ci: None,
                }),
                ..Progress::new(Phase::PullRequest, "ready to merge")
            }),
        };
        show_state(&mut task, &ready, 9_000, none);
        assert_eq!(shown(&task), json!({ "state": "open", "ci": "passing" }));
        let merged = done("Pull request #12 was merged: https://x");
        show_state(&mut task, &merged, 12_000, none);
        assert_eq!(
            serde_json::to_value(&task.card).unwrap(),
            json!({
                "kind": "pr", "who": "@w:app", "peer": "w", "started_ms": 1000,
                "waits": [
                    { "kind": "ci", "since_ms": 2000, "until_ms": 4000 },
                    { "kind": "person", "since_ms": 4000, "until_ms": 6000 },
                    { "kind": "github", "since_ms": 6000, "until_ms": 9000 },
                    { "kind": "merge", "since_ms": 9000, "until_ms": 12000 },
                ],
                "pull": { "state": "merged", "ci": "passing" },
            })
        );

        let mut closed = step_view(3, 1, &plan.steps[1], None);
        closed.pull = Some(pull.clone());
        show_state(
            &mut closed,
            &open(Some(Ci::Passing), Waiting::Github),
            1_000,
            none,
        );
        let failed = StepState::failed(
            Some("w".into()),
            "Pull request #12 was closed without being merged: https://x".into(),
        );
        show_state(&mut closed, &failed, 2_000, none);
        let card = serde_json::to_value(&closed.card).unwrap();
        assert_eq!(card["pull"], json!({ "state": "closed", "ci": "passing" }));
        assert_eq!(
            card["failure"],
            "pull request #12 closed without being merged"
        );
    }

    /// A step's card says work on it began once its peer reported some, not once it was sent
    /// or queued there, and keeps that while it queues again and once it is cancelled.
    #[test]
    fn a_steps_card_says_it_ran_once_its_peer_worked_on_it_not_once_it_was_sent() {
        let plan = Plan::parse("make @w:app Make it\nship after make pr @w:app Open it").unwrap();
        let none = |_: &str| None::<PeerInfo>;
        let running = |progress: Option<Progress>| StepState::Running {
            peer: "w".into(),
            progress,
        };
        // As its peer reports it: timed when it came in.
        let reported = |phase, text: &str| {
            running(Some(Progress {
                since_ms: Some(1_000),
                ..Progress::new(phase, text)
            }))
        };
        let cancelled = StepState::Cancelled {
            peer: Some("w".into()),
            by: "you".into(),
            why: None,
        };
        let on_its_way = [
            running(None),
            running(Some(Progress::new(
                Phase::Running,
                "moved here: w2 is full",
            ))),
            reported(Phase::Queued, "waiting for a free slot on w"),
            reported(Phase::Reconnecting, "w went away"),
        ];
        for (at, work) in [
            (0, reported(Phase::Running, "the model is working")),
            (1, reported(Phase::PullRequest, "opening the pull request")),
        ] {
            let mut task = step_view(2, 1, &plan.steps[at], None);
            for state in &on_its_way {
                show_state(&mut task, state, 1_000, none);
            }
            let mut unstarted = task.clone();
            show_state(&mut unstarted, &cancelled, 2_000, none);
            assert_eq!(unstarted.card.started_ms, Some(1_000));
            assert!(!unstarted.card.ran, "sent and queued, it never ran");

            show_state(&mut task, &work, 2_000, none);
            assert!(task.card.ran);
            for state in on_its_way.iter().chain([&cancelled]) {
                show_state(&mut task, state, 3_000, none);
                assert!(task.card.ran, "it ran before {state:?}");
            }
        }
        // A team step's lead is running before its model has a slot to write the plan in.
        let says = |phase| Progress {
            since_ms: Some(1_000),
            ..Progress::new(phase, "the team plan")
        };
        assert!(!began("team", Some(&says(Phase::Running))));
        assert!(began("team", Some(&says(Phase::Team))));
        // Cancelled while its next draft waits for a slot, it ran: its model wrote one.
        let plan = Plan::parse("build team @w:app Build it").unwrap();
        let mut team = step_view(2, 1, &plan.steps[0], None);
        let queued = reported(Phase::Queued, "waiting for a free slot on w");
        show_state(&mut team, &queued, 1_000, none);
        assert!(!team.card.ran, "its first draft has no slot yet");
        let drafting = Progress {
            drafting: true,
            ..says(Phase::Running)
        };
        for state in [running(Some(drafting)), queued, cancelled] {
            show_state(&mut team, &state, 2_000, none);
            assert!(team.card.ran, "{state:?}");
        }
    }

    /// A single task's card says it ran once its peer reported work on it, and keeps that when
    /// the connection drops: Tasks then lists it in Waiting, else in Not started.
    #[test]
    fn a_single_tasks_card_says_it_ran_once_its_peer_worked_on_it() {
        let mut task = super::super::tests::task(1, "running", None);
        let lost = Progress::new(Phase::Reconnecting, "lost the connection to w");
        for progress in [Progress::new(Phase::Queued, "waiting"), lost.clone()] {
            task_reported(&mut task, progress);
            assert!(!task.card.ran);
        }
        task_reported(&mut task, Progress::new(Phase::Running, "the model works"));
        task_reported(&mut task, lost.clone());
        assert!(task.card.ran);
        assert_eq!(task.progress, Some(lost));
    }

    /// Issue #2468: a pull request step that ends with its pull request merged keeps it in its
    /// finished state and its saved run record. The run that resumes it reuses the step as it
    /// ended, opening or following no pull request for it, and the reused step's task links
    /// that pull request, its card saying it merged (tests/plan_graph.test.cjs draws this
    /// task). A record saved before the pull request was kept still reads, and its task links
    /// none.
    #[test]
    fn a_reused_pull_request_steps_task_links_the_pull_request_it_merged() {
        let runs = tempfile::tempdir().unwrap();
        let text = "mcp @w:app Add the tools\nship-mcp after mcp pr @w:app Ship them\n\
                    ok after ship-mcp approve @me Sign it";
        let url = "https://github.com/mcbelton/proofkin/pull/2401";
        let followed = PullRef {
            number: 2401,
            url: url.into(),
        };
        let output = format!(
            "Pull request #2401 was merged: {url}\n\nIt has the work of branch `p2p/boss/1-1`."
        );
        let kept = crate::plan::FinishedPull {
            number: 2401,
            url: url.into(),
            merged: true,
        };
        // As the run ends the step: with the pull request its peer said it followed.
        let finished = done(&output).with_pull(Some(&followed));
        assert_eq!(finished.finished_pull(), Some(&kept));
        let other = PullRef {
            number: 7,
            url: "https://github.com/mcbelton/proofkin/pull/7".into(),
        };
        assert_eq!(done(&output).with_pull(Some(&other)).finished_pull(), None);

        let plan = Plan::parse(text).unwrap();
        let states = BTreeMap::from([
            ("mcp".to_owned(), done("did it")),
            ("ship-mcp".to_owned(), finished),
            (
                "ok".to_owned(),
                StepState::failed(None, "the agent stopped".into()),
            ),
        ]);
        let mut run = crate::runs::RunRecord::new("boss", "boss-id", text, &plan, &states, 0);
        run.id = "run-1".into();
        run.save(runs.path()).unwrap();
        let json = std::fs::read_to_string(runs.path().join("run-1").join("run.json")).unwrap();
        let saved: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            saved["steps"][1]["state"]["pull"],
            json!({ "number": 2401, "url": url, "merged": true })
        );
        let loaded = crate::runs::RunRecord::load(runs.path(), "run-1").unwrap();
        assert_eq!(loaded.steps[1].state.finished_pull(), Some(&kept));
        assert!(
            loaded
                .render_markdown()
                .contains(&format!("- Pull request: #2401 merged: {url}\n"))
        );

        let resumed = crate::resume::prepare(
            runs.path(),
            "run-1",
            "boss-id",
            &crate::resume::Ask::default(),
        )
        .unwrap();
        assert_eq!(resumed.reused, ["mcp", "ship-mcp"]);
        assert_eq!(resumed.runs, ["ok"]);
        assert_eq!(resumed.finished["ship-mcp"].finished_pull(), Some(&kept));
        // Nothing opens, follows or ships a pull request for it again.
        assert!(resumed.pulls.is_empty() && resumed.kept_branches.is_empty());
        let running = crate::resume::running_plan(&resumed.plan, &resumed.reused);
        assert!(running.steps.iter().all(|step| !step.pr), "{running:?}");

        // Its task in the plan that resumes it, as /api/tasks gives it.
        let none = |_: &str| None::<PeerInfo>;
        let mut task = step_view(1975, 1973, &resumed.plan.steps[1], None);
        show_state(&mut task, &resumed.finished["ship-mcp"], 1_000, none);
        let shown = serde_json::to_value(&task).unwrap();
        assert_eq!(shown["pull_request"], true);
        assert_eq!(shown["pull"], json!({ "number": 2401, "url": url }));
        assert_eq!(shown["card"]["pull"], json!({ "state": "merged" }));

        // A record saved before: its step reads, merged as its result says, linking nothing.
        let older: StepState = serde_json::from_value(json!({
            "status": "done", "peer": "w", "output": output, "verified": false,
        }))
        .unwrap();
        assert_eq!(older.finished_pull(), None);
        let mut task = step_view(1975, 1973, &resumed.plan.steps[1], None);
        show_state(&mut task, &older, 1_000, none);
        let shown = serde_json::to_value(&task).unwrap();
        assert_eq!(shown.get("pull"), None);
        assert_eq!(shown["card"]["pull"], json!({ "state": "merged" }));
    }

    /// A plan's wait lines say how each stands: waiting (with whether its issue is open and
    /// the plan running here that works on it, and how far that plan is), waiting for its
    /// owner, met, or dropped when its owner started the plan without waiting.
    #[test]
    fn a_plans_wait_lines_say_how_each_stands_and_which_plan_works_on_it() {
        let issue = |n| Wait::Issue(NamedIssue::Local(n));
        let asked = [issue(1393), Wait::Plan(698), issue(1400)];
        let start = PlanRunView::starting(5_000, &asked);
        assert_eq!(start.started_ms, Some(5_000));
        assert_eq!(
            serde_json::to_value(&start.waits).unwrap(),
            json!([
                { "wait": "#1393", "state": "waiting", "text": "Waiting for #1393" },
                { "wait": "plan 698", "state": "waiting", "text": "Waiting for plan 698" },
                { "wait": "#1400", "state": "waiting", "text": "Waiting for #1400" },
            ])
        );

        // The plan working on #1393 is tracked on it; another plan is tracked on #1401.
        let other =
            Plan::parse("track: #1393\nlayout @w:app Lay it out\ndraw after layout @w:app Draw it")
                .unwrap();
        let tracked = crate::tracker::IssueRef {
            number: 1401,
            url: "https://github.com/acme/app/issues/1401".into(),
        };
        let issues = plan_issues(&other, Some("acme/app"), [&tracked].into_iter());
        let in_repo = |number| NamedIssue::Qualified {
            repo: "acme/app".into(),
            number,
        };
        assert_eq!(issues, [in_repo(1393), in_repo(1401)]);
        let running = [crate::plan::waits::Running {
            plan: 701,
            title: "Plan view".into(),
            issues,
            ..Default::default()
        }];
        let step = |id, status, plan| super::super::tests::task(id, status, Some(plan));
        let tasks = [
            step(1, "done", 701),
            step(2, "failed", 701),
            step(3, "running", 701),
            step(4, "done", 9),
        ];
        let dir = tempfile::tempdir().unwrap();

        // Held for #1393 and plan 698, which failed; #1400 met; then its owner adds a wait
        // for plan 700, which is met, and starts the plan without waiting for the rest.
        let pauses = crate::plan::RunPauses::new(Paused {
            waits: asked.iter().cloned().map(WaitOn::new).collect(),
            ..Paused::default()
        });
        pauses.saw(vec![
            (
                issue(1393),
                crate::plan::waits::Status::Waiting(
                    "Waiting for #1393 (Plan view) to merge".into(),
                ),
            ),
            (
                Wait::Plan(698),
                crate::plan::waits::Status::Blocked(
                    "Waiting for you: plan 698 (Layout) failed: step draw failed".into(),
                ),
            ),
            (issue(1400), crate::plan::waits::Status::Met),
        ]);
        let lines = |paused: &Paused| {
            let open = |wait: &Wait| (*wait == issue(1393)).then_some(true);
            let by = |wait: &Wait| {
                let working =
                    crate::plan::waits::working_plan(dir.path(), &running, wait, Some("acme/app"))?;
                Some(plan_seen(working, &tasks))
            };
            serde_json::to_value(wait_lines(&asked, paused, open, by)).unwrap()
        };
        assert_eq!(
            lines(&pauses.now()),
            json!([
                {
                    "wait": "#1393", "state": "waiting",
                    "text": "Waiting for #1393 (Plan view) to merge", "open": true,
                    "by": { "plan": 701, "title": "Plan view", "steps": 3, "done": 1, "failed": 1 },
                },
                {
                    "wait": "plan 698", "state": "blocked",
                    "text": "Waiting for you: plan 698 (Layout) failed: step draw failed",
                },
                { "wait": "#1400", "state": "met", "text": "#1400 is done", "open": false },
            ])
        );
        assert!(pauses.wait_for(WaitOn::new(Wait::Plan(700))));
        pauses.saw(vec![(Wait::Plan(700), crate::plan::waits::Status::Met)]);
        assert!(pauses.stop_waiting());
        let now = pauses.now();
        assert_eq!(now.met, [issue(1400), Wait::Plan(700)]);
        assert_eq!(
            lines(&now),
            json!([
                {
                    "wait": "#1393", "state": "dropped",
                    "text": "Started without waiting for #1393", "open": true,
                },
                {
                    "wait": "plan 698", "state": "dropped",
                    "text": "Started without waiting for plan 698",
                },
                { "wait": "#1400", "state": "met", "text": "#1400 is done", "open": false },
                { "wait": "plan 700", "state": "met", "text": "plan 700 is done" },
            ])
        );
    }

    /// Issue #1891: a plan whose run is tracked in Azure Boards works on no GitHub issue there:
    /// its work item and its steps' Tasks aren't issues it works on, so a plan that waits for
    /// GitHub issue #1450 isn't told it works on it, though its work item is 1450.
    #[test]
    fn a_runs_work_items_in_azure_boards_are_no_issues_another_plans_wait_is_worked_on_by() {
        let plan = Plan::parse("tracker: ado:acme/app\nfix @w:app Fix it").unwrap();
        let item = |number: u64| crate::tracker::IssueRef {
            number,
            url: format!("https://dev.azure.com/acme/app/_workitems/edit/{number}"),
        };
        let (run, task) = (item(1450), item(1451));
        let issues = plan_issues(&plan, None, [&run, &task].into_iter());
        assert!(issues.is_empty(), "{issues:?}");
        let running = [crate::plan::waits::Running {
            plan: 801,
            issues,
            ..Default::default()
        }];
        let dir = tempfile::tempdir().unwrap();
        let wait = Wait::Issue(NamedIssue::Local(1450));
        let working =
            crate::plan::waits::working_plan(dir.path(), &running, &wait, Some("acme/app"));
        assert!(working.is_none(), "{working:?}");
    }

    /// Each step of a plan carries what the plan is about, for the Plans view (#1499): its
    /// about: line, else its first claim, else its first step's task, with when it started and
    /// its wait: lines, none looked at yet.
    #[test]
    fn a_plans_steps_say_what_the_plan_is_about() {
        let plan = |text: &str| Plan::parse(text).unwrap();
        let about = plan(
            "about: Plans  view\n  Every plan as one graph\nwait: #1393\n\
             claim: C-1 It draws\na @w:app claims=C-1 verify=test Draw it",
        );
        assert_eq!(
            serde_json::to_value(PlanRunView::of(&about, 5_000)).unwrap(),
            json!({
                "title": "Plans view",
                "started_ms": 5_000,
                "waits": [{ "wait": "#1393", "state": "waiting", "text": "Waiting for #1393" }],
            })
        );
        let claimed = plan("claim: C-1 It draws the plans\na @w:app claims=C-1 verify=t Draw it");
        assert_eq!(PlanRunView::of(&claimed, 1).title, "It draws the plans");
        let unnamed = plan("a @w:app Lay the plans out\nb after a @w:app Draw");
        let bare = PlanRunView::of(&unnamed, 1);
        assert_eq!(bare.title, "Lay the plans out");
        assert!(bare.waits.is_empty());
    }
}
