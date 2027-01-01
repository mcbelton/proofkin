//! The run performance ledger (#2267): where a plan run's time, tokens, premium requests and
//! retries go. The boss keeps one for each of its plan runs, written as the run goes,
//! atomically, beside the run's record: `runs/<id>/metrics.json` ([`FILE`]), with its format's
//! [`VERSION`].
//!
//! For each step ([`StepLedger`]) it keeps each placement of the step on a member
//! ([`Execution`]: the task the step was sent as), each model attempt ([`Attempt`]) and each
//! round of a pull request step ([`Round`]):
//!
//! - the member, and the model (the one the task's result names, else the one the step asks
//!   for);
//! - the wall time, split into what it went to ([`Split`]): the plan's waits, a free slot or
//!   the member's hourly limit, the member (away or reconnecting), the model, each check by
//!   name, the pull request's CI, and anything else. The boss reads that from the step's state
//!   and from what its member reports of it as it comes; the parts add up to the wall time.
//!   The time the boss's machine slept is kept apart ([`Split::asleep_ms`]): none of the parts,
//!   nor the wall time;
//! - how each attempt ended, as the retrospective has it ([`AttemptEnd`]), how each task ended
//!   ([`TaskEnd`]), and each move, cancellation and refusal with its time, member and kind
//!   ([`Event`]);
//! - the tool calls, edits and files changed its member reported (counts, and whether the
//!   files were only documentation);
//! - where each attempt's model spent its time, as its member timed it ([`Timing`], #2470):
//!   its tool calls' time by kind, its shell commands' by class (build, test, git, other), its
//!   model turns' time with the provider's retries and rate-limit waits, its machine's load,
//!   and its checks' build and run times;
//! - what its task's result says it used ([`Usage`]): tokens, premium requests and cost.
//!
//! It totals them ([`Totals`]) per step, per run ([`RunLedger::runs`]) and per issue: the
//! run's and each step's ([`RunLedger::issues`]).
//!
//! The boss's machine may sleep while a run goes on (#243). What its steps did then, the boss
//! didn't see, and the limits it holds them to count only awake time (a step's grace for its
//! member, the cap on one model run), so a run's ledger keeps that time out of its steps'
//! times: a ticker tells it every [`AWAKE_TICK`] that the machine is awake, and time since it
//! was last seen awake longer than a tick may take ([`crate::awake::counted`]) went to sleep.
//!
//! It keeps only times, counts, ids, members, models and check names, and kinds of ending or
//! reason: never a prompt or an output, a tool's arguments, nor a file's contents or path, and
//! nothing of other people's tasks beyond what the boss keeps anyway (a wait for a slot says
//! how long it lasted, not whose task held the slot). A name is kept on one line, without
//! control characters, as at most [`MAX_NAME`] characters.
//!
//! A run that goes on after its agent restarted continues its ledger, and a run that resumes a
//! stopped one ([`crate::resume`]) starts from that run's: what each run recorded stays under
//! its id, and a task's usage counts once, however often its result comes. A missing, older or
//! malformed ledger never fails a run or a reader: the run starts a new one, and
//! [`RunLedger::load`] reads none. Nor does one larger than [`MAX_BYTES`], of more than
//! [`MAX_VALUES`] values, or that isn't a file of its own: it is never read.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

use crate::agent::Delivered;
use crate::evidence::{EvidenceKind, MAX_ATTEMPTS};
use crate::llm::timing::{
    AttemptTiming, CheckTime, LONGEST_MS, Load, ProviderTime, ShellClass, ToolKind, Total,
};
use crate::plan::{Plan, RunPauses, Step, StepState};
use crate::protocol::{Phase, Progress, Waiting};
use crate::retro::{AttemptEnd, Observation, RoundKind};
use crate::runs::RunRecord;
use crate::tracker::{IssueRef, TrackedRun};

/// The ledger's file in a run's folder, beside its `run.json`.
pub const FILE: &str = "metrics.json";
/// The ledger's format, written in each one.
pub const VERSION: u32 = 1;
/// The largest ledger read: a larger one reads as none, so a run whose own ledger, or the
/// ledger of the run it resumes, is larger starts a new one.
pub const MAX_BYTES: u64 = 16 * 1024 * 1024;
/// The most values (objects, arrays and the items in them) a ledger read may hold: one with
/// more reads as none, as a larger one does. Reading a value takes up to hundreds of times the
/// memory it takes in the file (an execution written `{}` takes hundreds of bytes), so a ledger
/// of many small values, though under [`MAX_BYTES`], could exhaust what reads it. A step placed
/// as often as a ledger keeps, each time with its attempts and checks, writes under a fifth of
/// it.
pub const MAX_VALUES: usize = 250_000;
/// How often the ledger is written at most while only what its steps do changes: what they
/// start and end is written at once.
const WRITE_EVERY_MS: u64 = 15_000;
/// How often a run's ledger is told the boss's machine is awake (see [`Ledger::open`]): as
/// often as [`crate::awake`]'s waits tick.
const AWAKE_TICK: Duration = crate::awake::TICK;
/// The most executions and events a step keeps, rounds an execution keeps and check results
/// an attempt keeps, so a step placed over and over (#2266) keeps its ledger's size bounded.
const MAX_EXECUTIONS: usize = 500;
const MAX_EVENTS: usize = 500;
const MAX_ROUNDS: usize = 100;
const MAX_CHECKS: usize = 50;
/// The most failing checks a round names, as the retrospective keeps them.
const MAX_FAILING_CHECKS: usize = 10;
/// The most characters of a member's, model's or check's name it keeps.
const MAX_NAME: usize = 100;
/// What a step that waits for its member says when the wait is for room there, not for the
/// member: its full queue, or its hourly limit for this agent (#2205).
const SLOT_WAITS: [&str; 3] = ["queue is full", "full queue", "hourly limit"];

/// What a part of a step's wall time went to (see [`Split`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// The plan's waits: its `wait:` lines and pauses, a sign-off, or its owner's approval to
    /// share their knowledge with its member.
    PlanWaits,
    /// A free slot: in its member's queue or folder, the boss's line, a full queue, its
    /// member's hourly limit, a check slot or room on its member's machine.
    Slot,
    /// Its member: paused, away, gone, reconnecting or installing an upgrade.
    Member,
    /// Its model's work (a team step's lead running its team plan, a Work IQ step's answer).
    Model,
    /// A check its member ran after the model (see [`Split::checks`]).
    Checks,
    /// Its pull request's CI, reviews and merge.
    Ci,
    /// Anything else: the boss placing it, its member committing, a pull request step opening
    /// its pull request, an availability step waiting for its peer to finish its work.
    #[serde(other)]
    Other,
}

/// A wall time, split into what it went to: the parts add up to it, and the checks by name to
/// their part (see [`Split::adds_up`]). The time the boss's machine slept is kept beside it
/// ([`Split::asleep_ms`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Split {
    pub wall_ms: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub plan_waits_ms: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub slot_ms: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub member_ms: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub model_ms: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub checks_ms: u64,
    /// Each check's time, by its name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub checks: BTreeMap<String, u64>,
    #[serde(skip_serializing_if = "is_zero")]
    pub ci_ms: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub other_ms: u64,
    /// The time the boss's machine slept (#243): none of the parts, nor the wall time. What the
    /// step did then the boss didn't see, and its limits count only awake time.
    #[serde(skip_serializing_if = "is_zero")]
    pub asleep_ms: u64,
}

impl Split {
    fn add(&mut self, part: Part, check: Option<&str>, ms: u64) {
        if ms == 0 {
            return;
        }
        self.wall_ms = self.wall_ms.saturating_add(ms);
        let at = match (part, check) {
            (Part::PlanWaits, _) => &mut self.plan_waits_ms,
            (Part::Slot, _) => &mut self.slot_ms,
            (Part::Member, _) => &mut self.member_ms,
            (Part::Model, _) => &mut self.model_ms,
            (Part::Checks, Some(name)) => {
                let by_name = self.checks.entry(name.to_owned()).or_default();
                *by_name = by_name.saturating_add(ms);
                &mut self.checks_ms
            }
            (Part::Ci, _) => &mut self.ci_ms,
            (Part::Checks, None) | (Part::Other, _) => &mut self.other_ms,
        };
        *at = at.saturating_add(ms);
    }

    pub(crate) fn plus(&mut self, other: &Split) {
        for (at, more) in [
            (&mut self.wall_ms, other.wall_ms),
            (&mut self.plan_waits_ms, other.plan_waits_ms),
            (&mut self.slot_ms, other.slot_ms),
            (&mut self.member_ms, other.member_ms),
            (&mut self.model_ms, other.model_ms),
            (&mut self.checks_ms, other.checks_ms),
            (&mut self.ci_ms, other.ci_ms),
            (&mut self.other_ms, other.other_ms),
            (&mut self.asleep_ms, other.asleep_ms),
        ] {
            *at = at.saturating_add(more);
        }
        for (name, ms) in &other.checks {
            let by_name = self.checks.entry(name.clone()).or_default();
            *by_name = by_name.saturating_add(*ms);
        }
    }

    /// Whether its parts add up to its wall time, and its checks by name to their part.
    pub fn adds_up(&self) -> bool {
        let parts = [
            self.plan_waits_ms,
            self.slot_ms,
            self.member_ms,
            self.model_ms,
            self.checks_ms,
            self.ci_ms,
            self.other_ms,
        ];
        parts.iter().sum::<u64>() == self.wall_ms
            && self.checks.values().sum::<u64>() == self.checks_ms
    }
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// What a task's result says its work used, as its member's provider reported it: a figure it
/// didn't report is left out, never zero, and there is no cost unless it said one.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// Tokens its model read, those from its prompt cache included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    /// Of those, the ones read from its prompt cache.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    /// Tokens it wrote, its reasoning included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// GitHub Copilot premium requests, with the model's multiplier applied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub premium_requests: Option<f64>,
    /// What its provider estimated it cost, in US dollars.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

impl Usage {
    fn of(usage: &crate::llm::Usage) -> Self {
        Self {
            input_tokens: usage.input_tokens,
            cached_input_tokens: usage.cached_input_tokens,
            output_tokens: usage.output_tokens,
            premium_requests: usage.premium_requests.filter(|n| n.is_finite()),
            cost_usd: usage.cost_usd.filter(|n| n.is_finite()),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Adds `other`: each figure summed where either has it.
    pub(crate) fn plus(&mut self, other: &Usage) {
        fn tokens(a: &mut Option<u64>, b: Option<u64>) {
            *a = match (*a, b) {
                (Some(a), Some(b)) => Some(a.saturating_add(b)),
                (a, b) => a.or(b),
            };
        }
        fn amount(a: &mut Option<f64>, b: Option<f64>) {
            *a = match (*a, b) {
                (Some(a), Some(b)) => Some(a + b),
                (a, b) => a.or(b),
            };
        }
        tokens(&mut self.input_tokens, other.input_tokens);
        tokens(&mut self.cached_input_tokens, other.cached_input_tokens);
        tokens(&mut self.output_tokens, other.output_tokens);
        amount(&mut self.premium_requests, other.premium_requests);
        amount(&mut self.cost_usd, other.cost_usd);
    }
}

/// What a step, a run or an issue took in all: its wall time split (for a run or an issue, its
/// steps' times added up, steps that ran at once each counted), its placements on members,
/// attempts and rounds, the moves, cancellations and refusals, the tool calls, edits and files
/// changed (each execution's, added up), and what its tasks' results say they used.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Totals {
    #[serde(flatten)]
    pub time: Split,
    pub executions: u64,
    pub attempts: u64,
    pub rounds: u64,
    pub moves: u64,
    pub cancellations: u64,
    pub refusals: u64,
    pub tool_calls: u64,
    pub edits: u64,
    pub files_changed: u64,
    #[serde(skip_serializing_if = "Usage::is_empty")]
    pub usage: Usage,
}

impl Totals {
    fn plus(&mut self, other: &Totals) {
        self.time.plus(&other.time);
        for (at, more) in [
            (&mut self.executions, other.executions),
            (&mut self.attempts, other.attempts),
            (&mut self.rounds, other.rounds),
            (&mut self.moves, other.moves),
            (&mut self.cancellations, other.cancellations),
            (&mut self.refusals, other.refusals),
            (&mut self.tool_calls, other.tool_calls),
            (&mut self.edits, other.edits),
            (&mut self.files_changed, other.files_changed),
        ] {
            *at = at.saturating_add(more);
        }
        self.usage.plus(&other.usage);
    }

    fn execution(&mut self, execution: &Execution) {
        self.executions += 1;
        self.attempts += execution.all_attempts().count() as u64;
        self.rounds += execution.rounds.len() as u64;
        self.tool_calls = self.tool_calls.saturating_add(execution.tool_calls);
        self.edits = self.edits.saturating_add(execution.edits);
        self.files_changed = self.files_changed.saturating_add(execution.files_changed);
        if let Some(usage) = &execution.usage {
            self.usage.plus(usage);
        }
    }

    fn event(&mut self, event: &Event) {
        match event.kind {
            EventKind::Moved => self.moves += 1,
            EventKind::Cancelled => self.cancellations += 1,
            EventKind::Refused => self.refusals += 1,
            EventKind::Other => {}
        }
    }
}

/// What kind of step it is, as the retrospective names them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    /// A person's sign-off: its time is the plan's waits.
    SignOff,
    PullRequest,
    Team,
    Availability,
    Microsoft365Changes,
    WorkIq,
    #[default]
    Model,
    #[serde(other)]
    Other,
}

fn kind_of(step: &Step) -> StepKind {
    if step.approve {
        StepKind::SignOff
    } else if step.pr {
        StepKind::PullRequest
    } else if step.team.is_some() {
        StepKind::Team
    } else if step.availability.is_some() {
        StepKind::Availability
    } else if step.applies_changes().is_some() {
        StepKind::Microsoft365Changes
    } else if step.is_workiq() {
        StepKind::WorkIq
    } else {
        StepKind::Model
    }
}

/// How a step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepEnd {
    Done,
    Failed,
    Skipped,
    Cancelled,
    #[serde(other)]
    Other,
}

impl StepEnd {
    fn of(state: &StepState) -> Option<Self> {
        match state {
            StepState::Done { .. } => Some(Self::Done),
            StepState::Failed { .. } => Some(Self::Failed),
            StepState::Skipped { .. } => Some(Self::Skipped),
            StepState::Cancelled { .. } => Some(Self::Cancelled),
            StepState::Waiting | StepState::WaitingForPeer { .. } | StepState::Running { .. } => {
                None
            }
        }
    }
}

/// How a step's task ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskEnd {
    /// Its work finished, its checks passing, or its sign-off was answered.
    Finished,
    /// Its work failed: its checks failed, or its model or member failed it.
    Failed,
    /// Its member's machine stopped it before it finished.
    Stopped,
    /// Its member refused it (see [`Reason`]).
    Refused,
    /// The boss took it back from its member to place the step elsewhere.
    Moved,
    /// Its owner paused the step, which stopped its task.
    Paused,
    /// Its timeout cancelled it.
    TimedOut,
    /// Its member's connection dropped and didn't come back in time.
    Lost,
    /// The run was cancelled while it ran.
    Cancelled,
    /// The boss stopped or restarted while it ran, and didn't take it up again.
    Interrupted,
    /// It failed before its member answered.
    Error,
    #[serde(other)]
    Other,
}

/// What happened to a step's placement on a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// Its task was taken back from its member to place the step elsewhere.
    Moved,
    /// Its task was cancelled at its member: the run was cancelled, the step paused, or its
    /// timeout cancelled it.
    Cancelled,
    /// Its member refused its task.
    Refused,
    #[serde(other)]
    Other,
}

/// Why a move, cancellation or refusal happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Its owner moved it.
    Owner,
    /// The boss moved it: it waited long for its member or its machine, a member that could
    /// start it now came free, its member left its squad or dropped before it started, or a
    /// pull request's round moved to a member that could start it.
    Boss,
    /// Its run was cancelled.
    RunCancelled,
    /// Its owner paused it.
    Paused,
    /// Its timeout.
    Timeout,
    /// Its member's hourly limit for this agent (#2205).
    HourlyLimit,
    /// Its member's full queue.
    QueueFull,
    /// Its member was paused.
    PeerPaused,
    /// Its member was installing an upgrade.
    Upgrading,
    /// Its member's provider refused the model.
    ModelRefused,
    #[serde(other)]
    Other,
}

/// The event a task's end makes, if any.
fn event_of(end: TaskEnd, reason: Option<Reason>) -> Option<(EventKind, Reason)> {
    let kind = match end {
        TaskEnd::Moved => EventKind::Moved,
        TaskEnd::Refused => EventKind::Refused,
        TaskEnd::Paused | TaskEnd::TimedOut | TaskEnd::Cancelled => EventKind::Cancelled,
        _ => return None,
    };
    let reason = reason.unwrap_or(match end {
        TaskEnd::Moved => Reason::Boss,
        TaskEnd::Paused => Reason::Paused,
        TaskEnd::TimedOut => Reason::Timeout,
        TaskEnd::Cancelled => Reason::RunCancelled,
        _ => Reason::Other,
    });
    Some((kind, reason))
}

/// A move, cancellation or refusal of a step's task: when, at which member, what and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// The run it happened in.
    pub run: String,
    pub at_unix_ms: u64,
    pub kind: EventKind,
    pub member: String,
    pub reason: Reason,
}

/// A check's result, as its member reported it: its name, how long it ran and whether it
/// passed. Never its command or output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRun {
    pub name: String,
    pub millis: u64,
    pub passed: bool,
}

impl CheckRun {
    fn of(result: &crate::evidence::CheckResult) -> Self {
        Self {
            name: clean(&result.name),
            millis: result.millis,
            passed: result.passed,
        }
    }
}

impl From<&crate::retro::Check> for CheckRun {
    fn from(check: &crate::retro::Check) -> Self {
        Self {
            name: clean(&check.name),
            millis: check.millis,
            passed: check.passed,
        }
    }
}

/// A model attempt of a task, or of a pull request step's round.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Attempt {
    /// Its number, from 1.
    pub n: u32,
    /// How it ended, as its member's runtime said, else as its task's result shows.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub end: Option<AttemptEnd>,
    pub split: Split,
    /// Its checks' results.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckRun>,
    /// What its model did, as its member reported it: tool calls, edits, and the files it
    /// changed and whether they were all documentation.
    pub tool_calls: u64,
    pub edits: u64,
    pub files_changed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docs_only: Option<bool>,
    /// What its model spent its time on, as its member timed it (#2470); none from a member
    /// that doesn't, or a reading this version can't make out.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub timing: Option<Timing>,
}

/// What an attempt's model spent its time on, as its member timed it and sent it with its
/// task's result (#2470): its tool calls' time by kind and its shell commands' by class, its
/// model turns' time with the provider's retries and rate-limit waits, its machine's load while
/// it ran, and its checks' build and run times. Only kinds, classes, times, counts and load
/// numbers: never a command, its output or a file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timing {
    /// How long its model ran, while the member's machine was awake.
    pub model_ms: u64,
    /// Its tool calls by kind (`shell`, `read`, `edit`, `mcp`, `other`), and its shell
    /// commands by class (`build`, `test`, `git`, `other`): how many, and their time.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub kinds: BTreeMap<ToolKind, Total>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub shell: BTreeMap<ShellClass, Total>,
    /// Its model turns, added up: how many and their time, the time to their first tokens,
    /// the provider's retries and its waits on rate limits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderTime>,
    /// Its member's machine's load while its model ran, sampled every 30 s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load: Option<Load>,
    /// Its checks' times, each with its build apart from its run where the runner said.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckTime>,
}

impl Timing {
    /// What the ledger keeps of a member's timing of an attempt: its totals (not each call or
    /// turn, so the ledger's size stays bounded), its checks' names kept as any name, and
    /// readings no member could have made (over 100% CPU, a time over [`LONGEST_MS`]) brought
    /// within bounds.
    fn of(timed: &AttemptTiming) -> Self {
        let ms = |ms: u64| ms.min(LONGEST_MS);
        let provider = timed.provider.map(|provider| ProviderTime {
            ms: ms(provider.ms),
            first_token_ms: ms(provider.first_token_ms),
            rate_limit_wait_ms: ms(provider.rate_limit_wait_ms),
            ..provider
        });
        let load = timed.load.map(|mut load| {
            load.cpu_avg = load.cpu_avg.map(|cpu| cpu.min(100));
            load.cpu_peak = load.cpu_peak.map(|cpu| cpu.min(100));
            load.cpu_samples = load.cpu_samples.min(load.samples);
            load.cpu_busy = load.cpu_busy.min(load.cpu_samples);
            load.task_samples = load.task_samples.min(load.samples);
            load
        });
        Self {
            model_ms: ms(timed.model_ms),
            kinds: bounded(&timed.kinds),
            shell: bounded(&timed.shell),
            provider,
            load,
            checks: timed
                .checks
                .iter()
                .take(MAX_CHECKS)
                .map(|check| CheckTime {
                    name: clean(&check.name),
                    ms: ms(check.ms),
                    build_ms: check.build_ms.map(ms),
                    run_ms: check.run_ms.map(ms),
                })
                .collect(),
        }
    }

    /// Its shell commands' time in class `class`.
    pub fn shell_ms(&self, class: ShellClass) -> u64 {
        self.shell.get(&class).map_or(0, |total| total.ms)
    }
}

/// `totals`, each time no longer than [`LONGEST_MS`].
fn bounded<K: Copy + Ord>(totals: &BTreeMap<K, Total>) -> BTreeMap<K, Total> {
    totals
        .iter()
        .map(|(key, total)| {
            let ms = total.ms.min(LONGEST_MS);
            (*key, Total { ms, ..*total })
        })
        .collect()
}

/// A maintenance round of a pull request step: what it was about, as its member said when it
/// ended, and where its time went.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Round {
    /// Its number in its task, from 1.
    pub n: u32,
    /// None while it runs, or when its member didn't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<RoundKind>,
    /// For a CI round: the names of the failing checks it was about.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failing_checks: Vec<String>,
    /// It pushed a change.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pushed: bool,
    pub started_unix_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_unix_ms: Option<u64>,
    pub split: Split,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<Attempt>,
}

/// A placement of a step on a member: the task (or sign-off, or the boss's own work) it was
/// sent as, from when it was placed until it ended.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Execution {
    /// The run that placed it.
    pub run: String,
    /// Its task's id, when it had one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<u64>,
    pub member: String,
    /// The model and reasoning effort its result names, else those its step asks for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub placed_unix_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_unix_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<TaskEnd>,
    /// Taken up again after the boss restarted.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub resumed_after_restart: bool,
    /// It went on from the kept work, or the open pull request, of the placement before it,
    /// rather than start over (#4402).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub continues: bool,
    /// Awake time charged to this placement's step timeout, when it had one (#4402).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counted_ms: Option<u64>,
    pub split: Split,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<Attempt>,
    /// For a pull request step: its rounds.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rounds: Vec<Round>,
    /// Its task followed an open pull request.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pull_request: bool,
    /// Its attempts' tool calls and edits, added up.
    pub tool_calls: u64,
    pub edits: u64,
    /// The files it changed, and whether they were all documentation: those its commit
    /// changed (`committed`), else the most an attempt's model changed.
    pub files_changed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docs_only: Option<bool>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub committed: bool,
    /// What its task's result says it used; none when it said nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Its result was taken in: a result that comes again (after a restart) counts no more.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub result_counted: bool,
}

impl Execution {
    /// Its attempts, its rounds' included.
    pub(crate) fn all_attempts(&self) -> impl Iterator<Item = &Attempt> {
        self.attempts
            .iter()
            .chain(self.rounds.iter().flat_map(|round| &round.attempts))
    }

    /// Its counts from its attempts' (and its commit's files, when it says).
    fn tally(&mut self) {
        let (tool_calls, edits) = self.all_attempts().fold((0u64, 0u64), |(t, e), a| {
            (t.saturating_add(a.tool_calls), e.saturating_add(a.edits))
        });
        self.tool_calls = tool_calls;
        self.edits = edits;
        if !self.committed {
            self.files_changed = self
                .all_attempts()
                .map(|a| a.files_changed)
                .max()
                .unwrap_or(0);
            let docs: Vec<bool> = self.all_attempts().filter_map(|a| a.docs_only).collect();
            self.docs_only = (!docs.is_empty()).then(|| docs.iter().all(|docs| *docs));
        }
    }
}

/// What a step's time goes to now, while its run goes on, and since when: kept so that a run
/// going on after its agent restarted takes up where its time went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Open {
    pub since_unix_ms: u64,
    pub part: Part,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// The execution, round and attempt it goes to, by their place in their lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
}

impl Open {
    fn at(position: Position, since_unix_ms: u64) -> Self {
        Self {
            since_unix_ms,
            part: position.part,
            check: position.check,
            execution: position.execution,
            round: position.round,
            attempt: position.attempt,
        }
    }

    fn position(&self) -> Position {
        Position {
            part: self.part,
            check: self.check.clone(),
            execution: self.execution,
            round: self.round,
            attempt: self.attempt,
        }
    }
}

/// A step of a run's ledger.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StepLedger {
    pub kind: StepKind,
    /// Its issue: the one its run's tracking gave it, else the one it names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    /// How it ended; none while it hasn't.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<StepEnd>,
    /// Its wall time in each run, split: from when it could start (its steps before it done)
    /// until it ended.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub time: BTreeMap<String, Split>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub executions: Vec<Execution>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<Event>,
    pub totals: Totals,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<Open>,
}

/// A run's performance ledger, as saved (see the module's doc).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunLedger {
    pub version: u32,
    pub run: String,
    /// Its plan's ID in the web UI that ran it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<u64>,
    /// The run it resumes, whose ledger it went on from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumes: Option<String>,
    pub started_unix_ms: u64,
    pub updated_unix_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_unix_ms: Option<u64>,
    /// The run's issue, when it was tracked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    pub steps: BTreeMap<String, StepLedger>,
    /// All its steps, the runs it went on from included.
    pub totals: Totals,
    /// What each run recorded, by run: this one and those it went on from.
    pub runs: BTreeMap<String, Totals>,
    /// By issue: the run's issue (all its steps), and each step's.
    pub issues: BTreeMap<String, Totals>,
}

impl RunLedger {
    /// Where run `id` of `runs_dir` keeps its ledger.
    pub fn path(runs_dir: &Path, id: &str) -> PathBuf {
        runs_dir.join(id).join(FILE)
    }

    /// Run `id`'s ledger in `runs_dir`: none when it has none, or one that can't be read, and
    /// never one in a run folder a link leads to.
    pub fn load(runs_dir: &Path, id: &str) -> Option<Self> {
        Self::load_timed(runs_dir, id, &|_| {})
    }

    /// [`RunLedger::load`], telling `lap` once it has read the file and once it has parsed it.
    pub(crate) fn load_timed(runs_dir: &Path, id: &str, lap: &dyn Fn(&str)) -> Option<Self> {
        crate::profile::validate_name(id).ok()?;
        let folder = runs_dir.join(id);
        if !std::fs::symlink_metadata(&folder).is_ok_and(|meta| meta.is_dir()) {
            return None;
        }
        Self::read_timed(&folder.join(FILE), lap)
    }

    /// The ledger at `path`: none when there is none, or it can't be read. One larger than
    /// [`MAX_BYTES`], of more than [`MAX_VALUES`] values, or that isn't a file of its own (a
    /// link, a folder, a pipe), is never read, so it can't hold up or exhaust what reads it.
    /// What an older one doesn't have reads as nothing.
    pub fn read(path: &Path) -> Option<Self> {
        Self::read_timed(path, &|_| {})
    }

    fn read_timed(path: &Path, lap: &dyn Fn(&str)) -> Option<Self> {
        let bytes = read_at_most(path).ok().flatten();
        lap("ledger file");
        let bytes = bytes?;
        if too_many_values(&bytes) {
            return None;
        }
        let ledger: Self = serde_json::from_slice(&bytes).ok()?;
        crate::read_counts::count(|c| {
            for step in ledger.steps.values() {
                c.ledger_entries += 1 + step.executions.len() as u64;
            }
        });
        lap("ledger entries");
        Some(ledger)
    }

    /// The ledgers of the runs in `runs_dir` that have one that can be read, newest first.
    pub fn list(runs_dir: &Path) -> Vec<Self> {
        let Ok(entries) = std::fs::read_dir(runs_dir) else {
            return Vec::new();
        };
        let mut ledgers: Vec<Self> = entries
            .flatten()
            .filter_map(|entry| Self::load(runs_dir, entry.file_name().to_str()?))
            .collect();
        ledgers.sort_by(|a, b| b.run.cmp(&a.run));
        ledgers
    }

    /// What this run recorded itself, without the runs it went on from.
    pub fn own(&self) -> Totals {
        self.runs.get(&self.run).cloned().unwrap_or_default()
    }

    /// This ledger as run `run` goes on from it, resuming its run: what that run was doing
    /// when it was last written ends there.
    fn continued(mut self, run: &str) -> Self {
        let earlier = std::mem::replace(&mut self.run, run.to_owned());
        let at = self.updated_unix_ms;
        for step in self.steps.values_mut() {
            close_segment(step, &earlier, at);
            end_open(step, at);
        }
        self.resumes = Some(earlier);
        self.plan = None;
        self.finished_unix_ms = None;
        self
    }
}

/// Ends at `at` what of `step` hasn't ended: its executions, as interrupted, and their rounds.
fn end_open(step: &mut StepLedger, at: u64) {
    for execution in &mut step.executions {
        if execution.ended_unix_ms.is_none() {
            execution.ended_unix_ms = Some(at);
            execution.end.get_or_insert(TaskEnd::Interrupted);
        }
        for round in &mut execution.rounds {
            round.ended_unix_ms.get_or_insert(at);
        }
    }
}

/// The bytes of the file at `path`, read only when it is a file of its own (not a link, a
/// folder or a pipe) of at most [`MAX_BYTES`]: none otherwise.
pub(crate) fn read_at_most(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    crate::read_counts::count_file(bytes.len());
    Ok((bytes.len() as u64 <= MAX_BYTES).then_some(bytes))
}

/// Whether the JSON `bytes` hold more than [`MAX_VALUES`] values, counted without reading
/// them: each `{`, `[` and `,` outside a string starts an object, an array or the next item in
/// one, so there are at least as many of them as values to make.
pub(crate) fn too_many_values(bytes: &[u8]) -> bool {
    let (mut values, mut in_string, mut escaped) = (0usize, false, false);
    for &byte in bytes {
        if in_string {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
        } else if byte == b'"' {
            in_string = true;
        } else if matches!(byte, b'{' | b'[' | b',') {
            values += 1;
            if values > MAX_VALUES {
                return true;
            }
        }
    }
    false
}

/// Reads an optional value as none when it is one this version doesn't know.
fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// A name the ledger keeps: one line, redacted, without control characters (a member can't
/// carry a terminal's escape codes into what prints it), at most [`MAX_NAME`] characters.
fn clean(name: &str) -> String {
    let (name, _) = crate::redact::redact(name);
    crate::runs::one_line(&name)
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect()
}

/// Whether a changed file is documentation: Markdown and other prose files, the files under a
/// `docs` or `doc` folder, and a README, CHANGELOG, LICENSE or CONTRIBUTING file.
fn is_documentation(path: &str) -> bool {
    let path = path.replace('\\', "/").to_ascii_lowercase();
    let name = path.rsplit('/').next().unwrap_or_default();
    let prose = [".md", ".markdown", ".mdx", ".rst", ".adoc"]
        .iter()
        .any(|ext| name.ends_with(ext));
    let in_docs = ["docs/", "doc/"]
        .iter()
        .any(|dir| path.starts_with(dir) || path.contains(&format!("/{dir}")));
    let named = ["readme", "changelog", "license", "contributing"]
        .iter()
        .any(|doc| name == *doc || name.starts_with(&format!("{doc}.")));
    prose || in_docs || named
}

/// An issue as the ledger names it: `owner/repo#N` for one on GitHub, else its URL.
fn issue_key(issue: &IssueRef) -> String {
    let path = issue
        .url
        .split_once("://")
        .and_then(|(_, rest)| rest.split_once('/'))
        .map(|(_, path)| path);
    match path.and_then(|path| path.rsplit_once("/issues/")) {
        Some((repo, number)) if repo.split('/').count() == 2 && number.parse::<u64>().is_ok() => {
            format!("{repo}#{number}")
        }
        _ => issue.url.clone(),
    }
}

/// What the time of a step of kind `kind` goes to while `progress` says what it does (none:
/// nothing said yet), and the check it runs: one its text names, else `last`, the one it ran
/// last.
fn classify(
    kind: StepKind,
    progress: Option<&Progress>,
    last: Option<&str>,
) -> (Part, Option<String>) {
    if kind == StepKind::SignOff {
        return (Part::PlanWaits, None);
    }
    let Some(progress) = progress else {
        return (Part::Other, None);
    };
    let text = progress.text.as_str();
    let part = match progress.phase {
        Phase::Queued if progress.waiting == Some(Waiting::Signoff) => Part::PlanWaits,
        Phase::Queued => Part::Slot,
        Phase::PeerPaused if SLOT_WAITS.iter().any(|wait| text.contains(wait)) => Part::Slot,
        Phase::PeerPaused | Phase::Reconnecting => Part::Member,
        Phase::Checking
            if text.contains(crate::check_slots::WAITING) || crate::resources::is_wait(text) =>
        {
            Part::Slot
        }
        Phase::Checking => {
            let name = crate::check_history::running_check(text)
                .map(|(name, _)| clean(name))
                .or_else(|| last.map(str::to_owned));
            return match name {
                Some(name) => (Part::Checks, Some(name)),
                None => (Part::Other, None),
            };
        }
        phase => match progress.waiting {
            Some(Waiting::Github | Waiting::Merge | Waiting::Person | Waiting::Retry) => Part::Ci,
            Some(Waiting::Signoff) => Part::PlanWaits,
            Some(Waiting::Folder) => Part::Slot,
            Some(Waiting::Holder | Waiting::Upgrade) => Part::Member,
            // An availability step waits for its peer to finish its work before it changes it
            // (offline when idle): the peer is there and working, not away.
            Some(Waiting::Peer | Waiting::Other) => Part::Other,
            None => match (phase, kind) {
                (_, StepKind::Availability | StepKind::Microsoft365Changes) => Part::Other,
                (Phase::Running | Phase::Team, _) => Part::Model,
                _ => Part::Other,
            },
        },
    };
    (part, None)
}

/// Attempt `n` of `attempts`, made if it isn't there: none for a number no attempt has.
fn attempt_mut(attempts: &mut Vec<Attempt>, n: u32) -> Option<&mut Attempt> {
    if !(1..=MAX_ATTEMPTS).contains(&n) {
        return None;
    }
    let at = match attempts.iter().position(|a| a.n == n) {
        Some(at) => at,
        None => {
            let at = attempts.partition_point(|a| a.n < n);
            attempts.insert(
                at,
                Attempt {
                    n,
                    ..Attempt::default()
                },
            );
            at
        }
    };
    attempts.get_mut(at)
}

/// Attempt `n` of `execution`, in its round `round` when it is in one.
fn attempt_in(execution: &mut Execution, round: Option<usize>, n: u32) -> Option<&mut Attempt> {
    match round.and_then(|at| execution.rounds.get_mut(at)) {
        Some(round) => attempt_mut(&mut round.attempts, n),
        None => attempt_mut(&mut execution.attempts, n),
    }
}

/// Ends what `step`'s time goes to at `now`: the time since goes to its part, in run `run`, in
/// the step and in the execution, round and attempt it goes to.
fn close_segment(step: &mut StepLedger, run: &str, now: u64) {
    let Some(open) = step.open.take() else {
        return;
    };
    let ms = now.saturating_sub(open.since_unix_ms);
    let check = open.check.as_deref();
    each_split(step, run, &open, |split| split.add(open.part, check, ms));
}

/// Keeps the time from `from` to `to`, while the boss's machine slept, out of what `step`'s
/// time goes to: that ends at `from`, the time to `to` goes to [`Split::asleep_ms`] where it
/// went, and it goes on from `to`.
fn sleep_segment(step: &mut StepLedger, run: &str, from: u64, to: u64) {
    let Some(open) = step.open.clone() else {
        return;
    };
    let from = from.max(open.since_unix_ms);
    close_segment(step, run, from);
    let ms = to.saturating_sub(from);
    each_split(step, run, &open, |split| {
        split.asleep_ms = split.asleep_ms.saturating_add(ms);
    });
    step.open = Some(Open {
        since_unix_ms: to.max(from),
        ..open
    });
}

/// Does `what` to each split that the time `open` says goes to in `step`: the step's in run
/// `run`, and those of the execution, round and attempt it goes to.
fn each_split(step: &mut StepLedger, run: &str, open: &Open, mut what: impl FnMut(&mut Split)) {
    what(step.time.entry(run.to_owned()).or_default());
    let Some(execution) = open.execution.and_then(|at| step.executions.get_mut(at)) else {
        return;
    };
    what(&mut execution.split);
    let attempts = match open.round.and_then(|at| execution.rounds.get_mut(at)) {
        Some(round) => {
            what(&mut round.split);
            &mut round.attempts
        }
        None => &mut execution.attempts,
    };
    if let Some(attempt) = open.attempt.and_then(|n| attempt_mut(attempts, n)) {
        what(&mut attempt.split);
    }
}

/// What a step's time goes to: its part and check, and the execution, round and attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Position {
    part: Part,
    check: Option<String>,
    execution: Option<usize>,
    round: Option<usize>,
    attempt: Option<u32>,
}

impl Position {
    fn at_boss(part: Part) -> Self {
        Self {
            part,
            check: None,
            execution: None,
            round: None,
            attempt: None,
        }
    }
}

/// Where a step is, as the boss last said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    /// It hasn't started: it waits for the steps before it, or, once they are done, for the
    /// plan's waits or for the boss to place it.
    Waiting,
    /// It waits at the boss, for what the part says.
    AtBoss(Part),
    /// It was placed, or is about to be.
    Running(Part),
    Finished,
}

/// What the ledger follows of a step while its run goes on, besides what it keeps.
#[derive(Debug, Clone)]
struct Live {
    kind: StepKind,
    after: Vec<String>,
    /// The model and effort its step asks for.
    model: Option<String>,
    effort: Option<String>,
    status: Status,
    /// Its open execution, and the round and attempt it is on.
    execution: Option<usize>,
    round: Option<usize>,
    attempt: Option<u32>,
    /// The check it last ran in its open execution.
    check: Option<String>,
    /// Its open execution's task reports what it does: what its state says no longer counts.
    watched: bool,
    /// Its open execution is one the boss kept before it restarted.
    stale: bool,
}

/// A clock in Unix milliseconds.
pub(crate) type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

fn system_clock() -> Clock {
    Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    })
}

/// A run's ledger as the run keeps it.
struct Book {
    ledger: RunLedger,
    path: PathBuf,
    clock: Clock,
    live: BTreeMap<String, Live>,
    /// Each step's issue, as the run's tracking has it.
    step_issues: BTreeMap<String, String>,
    pauses: Option<RunPauses>,
    written_ms: u64,
    dirty: bool,
    /// Why it was last not written, said once.
    failed: Option<String>,
    /// Its run ended: nothing changes it any more.
    done: bool,
    /// When the boss's machine was last seen awake: by the ticker that tells the ledger so (see
    /// [`Ledger::open`]), or by what its run told it since. None while nothing tells it so: a
    /// long wait then isn't taken for a sleep.
    awake_ms: Option<u64>,
    /// Its steps' activity logs, kept beside it (#2783).
    activity: crate::step_activity::RunActivity,
}

/// A run's ledger, as its run keeps it (see the module's doc). The default keeps nothing: a run
/// that isn't saved, such as a plan a test runs, has none.
#[derive(Clone, Default)]
pub struct Ledger(Option<Arc<Mutex<Book>>>);

impl std::fmt::Debug for Ledger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Ledger"
        } else {
            "Ledger(none)"
        })
    }
}

impl Ledger {
    /// The ledger of run `run`, kept in `runs_dir` (`runs/<run>/metrics.json`): the one it has
    /// there already when it goes on after its agent restarted, else, for a run that resumes run
    /// `resumes`, that run's, else a new one. Opened on a tokio runtime, a ticker there tells it
    /// every [`AWAKE_TICK`] that the boss's machine is awake, until its run ends, so the time the
    /// machine sleeps is kept out of its steps' times (see [`Split::asleep_ms`]).
    pub fn open(runs_dir: &Path, run: &str, resumes: Option<&str>) -> Self {
        let ledger = Self::open_with(runs_dir, run, resumes, system_clock());
        ledger.watch();
        ledger
    }

    /// [`Ledger::open`], with `clock` telling the time.
    pub(crate) fn open_with(
        runs_dir: &Path,
        run: &str,
        resumes: Option<&str>,
        clock: Clock,
    ) -> Self {
        if crate::profile::validate_name(run).is_err() {
            return Self::default();
        }
        let path = RunLedger::path(runs_dir, run);
        let now = clock();
        let ledger = match RunLedger::load(runs_dir, run).filter(|ledger| ledger.run == run) {
            // Going on after its agent restarted, it hasn't finished.
            Some(ledger) => RunLedger {
                finished_unix_ms: None,
                ..ledger
            },
            None => match resumes.and_then(|earlier| RunLedger::load(runs_dir, earlier)) {
                Some(earlier) => earlier.continued(run),
                None => RunLedger {
                    version: VERSION,
                    run: run.to_owned(),
                    started_unix_ms: now,
                    updated_unix_ms: now,
                    ..RunLedger::default()
                },
            },
        };
        Self(Some(Arc::new(Mutex::new(Book {
            ledger,
            path,
            clock,
            live: BTreeMap::new(),
            step_issues: BTreeMap::new(),
            pauses: None,
            written_ms: 0,
            dirty: false,
            failed: None,
            done: false,
            awake_ms: None,
            activity: crate::step_activity::RunActivity::open(runs_dir, run, resumes),
        }))))
    }

    /// Its run's steps' activity logs (#2783), kept beside it in `runs/<run>/activity.json`, as
    /// it is: going on after its agent restarted, or from the run it resumes. None for a run
    /// that isn't saved.
    pub fn activity(&self) -> crate::step_activity::RunActivity {
        self.0
            .as_ref()
            .map(|book| book.lock().unwrap().activity.clone())
            .unwrap_or_default()
    }

    /// Starts the ticker that tells the ledger the boss's machine is awake (see
    /// [`Ledger::open`]), on the current tokio runtime: none outside one. It stops once the run
    /// ended or nothing keeps the ledger.
    fn watch(&self) {
        let (Some(book), Ok(runtime)) = (&self.0, tokio::runtime::Handle::try_current()) else {
            return;
        };
        let watched = Arc::downgrade(book);
        self.awake();
        runtime.spawn(async move {
            loop {
                tokio::time::sleep(AWAKE_TICK).await;
                let Some(book) = watched.upgrade() else {
                    return;
                };
                if !Ledger(Some(book)).awake() {
                    return;
                }
            }
        });
    }

    /// The boss's machine is awake now, as its ticker tells the ledger: whether the run goes on.
    fn awake(&self) -> bool {
        let Some(book) = &self.0 else {
            return false;
        };
        let mut book = book.lock().unwrap_or_else(PoisonError::into_inner);
        if book.done {
            return false;
        }
        book.woke();
        let now = book.now();
        book.awake_ms.get_or_insert(now);
        true
    }

    /// The ledger, its run's plan having ID `plan` in the web UI that runs it.
    pub fn with_plan(self, plan: Option<u64>) -> Self {
        if let Some(plan) = plan {
            self.with(|book| book.ledger.plan = Some(plan));
        }
        self
    }

    fn with(&self, edit: impl FnOnce(&mut Book)) {
        if let Some(book) = &self.0 {
            let mut book = book.lock().unwrap_or_else(PoisonError::into_inner);
            if !book.done {
                book.woke();
                edit(&mut book);
            }
        }
    }

    /// The run's tracking has its issues as `tracked` says.
    pub fn tracked(&self, tracked: &TrackedRun) {
        self.with(|book| book.tracked(tracked));
    }

    /// Its run starts running `plan`, whose pauses and waits are `pauses`.
    pub(crate) fn begin(&self, plan: &Plan, pauses: &RunPauses) {
        self.with(|book| book.begin(plan, pauses));
    }

    /// Step `id` is in `state` now, as the run says.
    pub(crate) fn state(&self, id: &str, state: &StepState) {
        self.with(|book| book.state(id, state));
    }

    /// Step `id` is placed on `member`, as task `task` when it is one (a task taken up again
    /// after this agent restarted goes on as it was).
    pub(crate) fn placed(&self, id: &str, member: &str, task: Option<u64>) {
        self.with(|book| book.placed(id, member, task, false));
    }

    /// [`Self::placed`], where it goes on from the kept work, or the open pull request, of the
    /// step's placement before it.
    pub(crate) fn placed_to_go_on(&self, id: &str, member: &str, task: Option<u64>) {
        self.with(|book| book.placed(id, member, task, true));
    }

    /// `report`, telling the ledger first what step `id`'s member reports of its task.
    pub(crate) fn watching<F>(&self, id: &str, mut report: F) -> impl FnMut(Progress) + use<F>
    where
        F: FnMut(Progress),
    {
        let (ledger, id) = (self.clone(), id.to_owned());
        move |progress| {
            ledger.with(|book| book.progress(&id, &progress));
            report(progress);
        }
    }

    /// Keep the timeout clock's own reading: the split can't distinguish a held merge
    /// from other CI time, or a base merge from other task work.
    pub(crate) fn counted(&self, id: &str, ms: u64) {
        self.with(|book| {
            if let Some(at) = book.live.get(id).and_then(|live| live.execution)
                && let Some(step) = book.ledger.steps.get_mut(id)
                && let Some(task) = step.executions.get_mut(at)
            {
                task.counted_ms = Some(ms);
            }
        });
    }

    /// Step `id`'s task on `member` ended with `result`, as `end` says, for `reason`.
    pub(crate) fn task_ended(
        &self,
        id: &str,
        member: &str,
        result: &anyhow::Result<Delivered>,
        end: TaskEnd,
        reason: Option<Reason>,
    ) {
        self.with(|book| book.task_ended(id, member, result, end, reason));
    }

    /// The run looks again: its plan's pauses and waits may have changed.
    pub(crate) fn tick(&self) {
        self.with(Book::tick);
    }

    /// The run ended, and `record` is its record: the ledger takes its issues from it, ends
    /// what still goes on, and is written one last time.
    pub fn finish(&self, record: &RunRecord) {
        self.with(|book| book.finish(record));
    }
}

impl Book {
    fn now(&self) -> u64 {
        (self.clock)()
    }

    /// Keeps the time since the boss's machine was last seen awake out of its steps' times when
    /// that is longer ago than a tick of [`AWAKE_TICK`] may take: as [`crate::awake`] counts
    /// such a tick, the machine slept. It is seen awake now.
    fn woke(&mut self) {
        let Some(seen) = self.awake_ms else {
            return;
        };
        let now = self.now();
        let took = Duration::from_millis(now.saturating_sub(seen));
        if crate::awake::counted(AWAKE_TICK, took) < took {
            let run = self.ledger.run.clone();
            for step in self.ledger.steps.values_mut() {
                sleep_segment(step, &run, seen, now);
            }
            self.dirty = true;
        }
        self.awake_ms = Some(now.max(seen));
    }

    fn tracked(&mut self, tracked: &TrackedRun) {
        if let Some(issue) = &tracked.issue {
            self.ledger.issue = Some(issue_key(issue));
        }
        for (step, issue) in &tracked.steps {
            self.step_issues.insert(step.clone(), issue_key(issue));
        }
    }

    fn begin(&mut self, plan: &Plan, pauses: &RunPauses) {
        let now = self.now();
        self.pauses = Some(pauses.clone());
        for step in &plan.steps {
            let entry = self.ledger.steps.entry(step.id.clone()).or_default();
            entry.kind = kind_of(step);
            if entry.issue.is_none() {
                entry.issue = step.issue.as_ref().map(ToString::to_string);
            }
            let mut live = Live {
                kind: entry.kind,
                after: step.after.clone(),
                model: step.model.as_deref().map(clean),
                effort: step.effort.as_deref().map(clean),
                status: Status::Waiting,
                execution: None,
                round: None,
                attempt: None,
                check: None,
                watched: false,
                stale: false,
            };
            // Going on after this agent restarted, it goes on from where its time went.
            if let Some(open) = &entry.open {
                live.execution = open.execution.filter(|at| *at < entry.executions.len());
                live.round = open.round;
                live.attempt = open.attempt;
                live.check.clone_from(&open.check);
                live.status = match live.execution {
                    Some(_) => Status::Running(open.part),
                    None => Status::AtBoss(open.part),
                };
                live.stale = live.execution.is_some();
            }
            self.live.insert(step.id.clone(), live);
        }
        self.changed(now, true);
    }

    fn state(&mut self, id: &str, state: &StepState) {
        let now = self.now();
        let Some(live) = self.live.get(id) else {
            return;
        };
        let (kind, before) = (live.kind, live.status);
        let waiting = matches!(state, StepState::Waiting | StepState::WaitingForPeer { .. });
        if live.execution.is_some() && waiting && live.stale {
            // Kept from before this agent restarted, it wasn't taken up again (yet).
            self.end_execution(id, now, TaskEnd::Interrupted, None, true);
        } else if live.execution.is_some() && state.finished() {
            let (end, reason) = match state {
                StepState::Cancelled { .. } => (TaskEnd::Cancelled, Some(Reason::RunCancelled)),
                _ => (TaskEnd::Interrupted, None),
            };
            self.end_execution(id, now, end, reason, true);
        }
        let Some(live) = self.live.get_mut(id) else {
            return;
        };
        live.status = match state {
            StepState::Waiting => Status::Waiting,
            StepState::WaitingForPeer { progress } => {
                Status::AtBoss(classify(kind, Some(progress), None).0)
            }
            StepState::Running { progress, .. } => match live.status {
                // Its task says what it does: its card's words come later, and say no more.
                Status::Running(part) if live.watched && live.execution.is_some() => {
                    Status::Running(part)
                }
                _ => {
                    let (part, check) = classify(kind, progress.as_ref(), live.check.as_deref());
                    if check.is_some() {
                        live.check = check;
                    }
                    Status::Running(part)
                }
            },
            _ => Status::Finished,
        };
        let after = live.status;
        if let Some(step) = self.ledger.steps.get_mut(id) {
            step.ended = StepEnd::of(state);
        }
        self.settle(now);
        let running = |status| matches!(status, Status::Running(_));
        self.changed(now, before != after && !(running(before) && running(after)));
    }

    fn placed(&mut self, id: &str, member: &str, task: Option<u64>, continues: bool) {
        let now = self.now();
        let run = self.ledger.run.clone();
        let (Some(live), Some(step)) = (self.live.get(id), self.ledger.steps.get(id)) else {
            return;
        };
        let (model, effort, open) = (live.model.clone(), live.effort.clone(), live.execution);
        // The same task, taken up again after this agent restarted.
        let same = task.and_then(|task| {
            step.executions
                .iter()
                .position(|e| e.run == run && e.task == Some(task))
        });
        if open.is_some() && open != same {
            self.end_execution(id, now, TaskEnd::Interrupted, None, true);
        }
        let Some(step) = self.ledger.steps.get_mut(id) else {
            return;
        };
        let execution = match same {
            Some(at) => {
                let execution = &mut step.executions[at];
                execution.ended_unix_ms = None;
                execution.end = None;
                execution.resumed_after_restart = true;
                Some(at)
            }
            None if step.executions.len() < MAX_EXECUTIONS => {
                step.executions.push(Execution {
                    run,
                    task,
                    member: clean(member),
                    model,
                    effort,
                    placed_unix_ms: now,
                    continues,
                    ..Execution::default()
                });
                Some(step.executions.len() - 1)
            }
            // Past the most it keeps, its time is the step's only.
            None => None,
        };
        // A round in progress when this agent restarted goes on.
        let round = execution.and_then(|at| {
            step.executions[at]
                .rounds
                .iter()
                .rposition(|round| round.ended_unix_ms.is_none())
        });
        if let Some(live) = self.live.get_mut(id) {
            live.execution = execution;
            live.round = round;
            live.attempt = None;
            live.check = None;
            live.watched = false;
            live.stale = false;
            if !matches!(live.status, Status::Running(_)) {
                live.status = Status::Running(Part::Other);
            }
        }
        self.settle(now);
        self.changed(now, true);
    }

    fn progress(&mut self, id: &str, progress: &Progress) {
        let now = self.now();
        let Some(live) = self.live.get_mut(id) else {
            return;
        };
        let Some(at) = live.execution else {
            return;
        };
        let Some(execution) = self
            .ledger
            .steps
            .get_mut(id)
            .and_then(|step| step.executions.get_mut(at))
        else {
            return;
        };
        live.watched = true;
        let attempt = progress.attempt.filter(|n| (1..=MAX_ATTEMPTS).contains(n));
        // A fact its member's runtime observed: a check's result, or how an attempt ended.
        if let Some(observation) = &progress.retro {
            if let Some(attempt) = attempt.and_then(|n| attempt_in(execution, live.round, n)) {
                match observation {
                    Observation::Check { check } => {
                        let check = CheckRun::from(check);
                        if attempt.checks.len() < MAX_CHECKS && !attempt.checks.contains(&check) {
                            attempt.checks.push(check);
                        }
                    }
                    Observation::AttemptEnded { reason } => attempt.end = Some(*reason),
                }
            }
            self.changed(now, true);
            return;
        }
        let mut urgent = false;
        // A pull request step's rounds start once its pull request is open.
        execution.pull_request |= progress.pull.is_some();
        let works = attempt.is_some()
            || progress.merging
            || matches!(progress.phase, Phase::Queued | Phase::Checking);
        if execution.pull_request
            && live.round.is_none()
            && progress.pull_round.is_none()
            && works
            && execution.rounds.len() < MAX_ROUNDS
        {
            execution.rounds.push(Round {
                n: u32::try_from(execution.rounds.len() + 1).unwrap_or(u32::MAX),
                started_unix_ms: now,
                ..Round::default()
            });
            live.round = Some(execution.rounds.len() - 1);
            urgent = true;
        }
        if let Some(activity) = &progress.activity
            && let Some(attempt) = attempt.and_then(|n| attempt_in(execution, live.round, n))
        {
            attempt.tool_calls = attempt.tool_calls.max(activity.tool_calls);
            attempt.edits = attempt.edits.max(activity.edits);
            let files = u64::try_from(activity.files.len()).unwrap_or(u64::MAX);
            attempt.files_changed = attempt.files_changed.max(files);
            if !activity.files.is_empty() {
                attempt.docs_only = Some(activity.files.iter().all(|f| is_documentation(f)));
            }
        }
        let (part, check) = classify(live.kind, Some(progress), live.check.as_deref());
        live.status = Status::Running(part);
        if check.is_some() {
            live.check = check;
        }
        live.attempt = match progress.phase {
            // Its connection dropped: as far as the boss knows, the attempt it was on goes on.
            Phase::Reconnecting => attempt.or(live.attempt),
            _ => attempt,
        };
        // A round just ended: what it was about, and whether it pushed a change.
        if let Some(ended) = &progress.pull_round {
            let round = match live.round.take() {
                Some(round) => Some(round),
                None if execution.rounds.len() < MAX_ROUNDS => {
                    execution.rounds.push(Round {
                        n: u32::try_from(execution.rounds.len() + 1).unwrap_or(u32::MAX),
                        started_unix_ms: now,
                        ..Round::default()
                    });
                    Some(execution.rounds.len() - 1)
                }
                None => None,
            };
            if let Some(round) = round.and_then(|at| execution.rounds.get_mut(at)) {
                round.kind = Some(ended.kind);
                round.failing_checks = ended
                    .failing_checks
                    .iter()
                    .take(MAX_FAILING_CHECKS)
                    .map(|name| clean(name))
                    .collect();
                round.pushed = ended.pushed;
                round.ended_unix_ms = Some(now);
            }
            live.attempt = None;
            urgent = true;
        }
        self.settle(now);
        self.changed(now, urgent);
    }

    fn task_ended(
        &mut self,
        id: &str,
        member: &str,
        result: &anyhow::Result<Delivered>,
        end: TaskEnd,
        reason: Option<Reason>,
    ) {
        let now = self.now();
        let run = self.ledger.run.clone();
        let (Some(live), Some(step)) = (self.live.get_mut(id), self.ledger.steps.get_mut(id))
        else {
            return;
        };
        // One whose placement it didn't see still counts.
        let at = match live.execution {
            Some(at) => at,
            None if step.executions.len() < MAX_EXECUTIONS => {
                step.executions.push(Execution {
                    run,
                    member: clean(member),
                    model: live.model.clone(),
                    effort: live.effort.clone(),
                    placed_unix_ms: now,
                    ..Execution::default()
                });
                live.execution = Some(step.executions.len() - 1);
                step.executions.len() - 1
            }
            None => return,
        };
        let (round, attempt) = (live.round, live.attempt);
        let Some(execution) = step.executions.get_mut(at) else {
            return;
        };
        let first = !execution.result_counted;
        if first {
            execution.result_counted = true;
            match result {
                Ok(delivered) => took_in(execution, delivered),
                // The attempt it was on ended with it.
                Err(_) => {
                    if let Some(attempt) = attempt.and_then(|n| attempt_in(execution, round, n)) {
                        attempt.end.get_or_insert(AttemptEnd::Interrupted);
                    }
                }
            }
        }
        self.end_execution(id, now, end, reason, first);
        self.settle(now);
        self.changed(now, true);
    }

    fn tick(&mut self) {
        let now = self.now();
        if self.settle(now) {
            self.changed(now, true);
        } else if self.dirty && now >= self.written_ms.saturating_add(WRITE_EVERY_MS) {
            self.write(now);
        }
    }

    fn finish(&mut self, record: &RunRecord) {
        if let Some(tracked) = &record.tracked {
            self.tracked(tracked);
        }
        for step in &record.steps {
            if step.state.finished() {
                self.state(&step.step.id, &step.state);
            }
        }
        let now = self.now();
        // Whatever still goes on ends with its run.
        let open: Vec<String> = self
            .live
            .iter()
            .filter(|(_, live)| live.execution.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        for id in open {
            self.end_execution(&id, now, TaskEnd::Interrupted, None, true);
        }
        for live in self.live.values_mut() {
            live.status = Status::Finished;
        }
        let run = self.ledger.run.clone();
        for step in self.ledger.steps.values_mut() {
            close_segment(step, &run, now);
            end_open(step, now);
        }
        self.ledger.finished_unix_ms = Some(now);
        self.write(now);
        self.done = true;
    }

    /// Ends step `id`'s open execution at `now` as `end` says, for `reason`: it makes its event
    /// unless its result came before (`event` false). The step waits at the boss until the run
    /// says where it is.
    fn end_execution(
        &mut self,
        id: &str,
        now: u64,
        end: TaskEnd,
        reason: Option<Reason>,
        event: bool,
    ) {
        let Some(live) = self.live.get_mut(id) else {
            return;
        };
        let Some(at) = live.execution.take() else {
            return;
        };
        let round = live.round.take();
        live.attempt = None;
        live.check = None;
        live.watched = false;
        live.stale = false;
        live.status = Status::Waiting;
        let Some(step) = self.ledger.steps.get_mut(id) else {
            return;
        };
        close_segment(step, &self.ledger.run, now);
        let Some(execution) = step.executions.get_mut(at) else {
            return;
        };
        execution.ended_unix_ms = Some(now);
        execution.end = Some(end);
        if let Some(round) = round.and_then(|at| execution.rounds.get_mut(at)) {
            round.ended_unix_ms.get_or_insert(now);
        }
        let member = execution.member.clone();
        if event
            && step.events.len() < MAX_EVENTS
            && let Some((kind, reason)) = event_of(end, reason)
        {
            step.events.push(Event {
                run: self.ledger.run.clone(),
                at_unix_ms: now,
                kind,
                member,
                reason,
            });
        }
    }

    /// What step `id`'s time goes to now: none while it can't start yet, or has ended.
    fn position(&self, id: &str) -> Option<Position> {
        let live = self.live.get(id)?;
        match live.status {
            Status::Finished => None,
            Status::Waiting if !self.ready(live) => None,
            Status::Waiting if self.held(id) => Some(Position::at_boss(Part::PlanWaits)),
            Status::Waiting => Some(Position::at_boss(Part::Other)),
            Status::AtBoss(part) => Some(Position::at_boss(part)),
            Status::Running(part) => {
                let check = live.check.clone().filter(|_| part == Part::Checks);
                let part = match (part, &check) {
                    (Part::Checks, None) => Part::Other,
                    (part, _) => part,
                };
                let placed = live.execution.is_some();
                Some(Position {
                    part,
                    check,
                    execution: live.execution,
                    round: live.round.filter(|_| placed),
                    attempt: live.attempt.filter(|_| placed),
                })
            }
        }
    }

    /// Whether a step can start: the steps it comes after are done.
    fn ready(&self, live: &Live) -> bool {
        live.after.iter().all(|before| {
            self.ledger
                .steps
                .get(before)
                .is_some_and(|step| step.ended == Some(StepEnd::Done))
        })
    }

    /// Whether the plan's pauses or waits hold step `id`.
    fn held(&self, id: &str) -> bool {
        self.pauses.as_ref().is_some_and(|pauses| pauses.holds(id))
    }

    /// Ends what each step's time went to where that changed, and starts what it goes to now:
    /// whether any changed.
    fn settle(&mut self, now: u64) -> bool {
        let ids: Vec<String> = self.live.keys().cloned().collect();
        let mut changed = false;
        for id in ids {
            let position = self.position(&id);
            let Some(step) = self.ledger.steps.get_mut(&id) else {
                continue;
            };
            if step.open.as_ref().map(Open::position) == position {
                continue;
            }
            close_segment(step, &self.ledger.run, now);
            step.open = position.map(|position| Open::at(position, now));
            changed = true;
        }
        changed
    }

    /// Writes the ledger now when `urgent` or it wasn't written for a while, else soon.
    fn changed(&mut self, now: u64, urgent: bool) {
        if urgent || now >= self.written_ms.saturating_add(WRITE_EVERY_MS) {
            self.write(now);
        } else {
            self.dirty = true;
        }
    }

    fn write(&mut self, now: u64) {
        // What goes on counts up to now in what is written.
        let run = self.ledger.run.clone();
        for step in self.ledger.steps.values_mut() {
            if let Some(open) = step.open.clone() {
                close_segment(step, &run, now);
                step.open = Some(Open {
                    since_unix_ms: now,
                    ..open
                });
            }
        }
        self.total();
        self.ledger.version = VERSION;
        self.ledger.updated_unix_ms = now;
        let written = serde_json::to_vec_pretty(&self.ledger)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| crate::store::write_atomic(&self.path, &bytes));
        match written {
            Ok(()) => self.failed = None,
            Err(error) => {
                let said = format!("{error:#}");
                if self.failed.as_deref() != Some(said.as_str()) {
                    eprintln!("run {}'s ledger isn't kept: {said}", self.ledger.run);
                }
                self.failed = Some(said);
            }
        }
        self.written_ms = now;
        self.dirty = false;
    }

    /// Totals each step, each run and each issue again.
    fn total(&mut self) {
        let mut all = Totals::default();
        let mut runs: BTreeMap<String, Totals> = BTreeMap::new();
        let mut issues: BTreeMap<String, Totals> = BTreeMap::new();
        for (id, step) in &mut self.ledger.steps {
            if let Some(issue) = self.step_issues.get(id) {
                step.issue = Some(issue.clone());
            }
            let mut totals = Totals::default();
            for (run, split) in &step.time {
                totals.time.plus(split);
                runs.entry(run.clone()).or_default().time.plus(split);
            }
            for execution in &mut step.executions {
                execution.tally();
                totals.execution(execution);
                runs.entry(execution.run.clone())
                    .or_default()
                    .execution(execution);
            }
            for event in &step.events {
                totals.event(event);
                runs.entry(event.run.clone()).or_default().event(event);
            }
            all.plus(&totals);
            if let Some(issue) = step
                .issue
                .as_ref()
                .filter(|i| Some(*i) != self.ledger.issue.as_ref())
            {
                issues.entry(issue.clone()).or_default().plus(&totals);
            }
            step.totals = totals;
        }
        if let Some(issue) = &self.ledger.issue {
            issues.insert(issue.clone(), all.clone());
        }
        self.ledger.totals = all;
        self.ledger.runs = runs;
        self.ledger.issues = issues;
    }
}

/// Takes in what a task's result says of `execution`: the model it ran with, what it used, where
/// each attempt's model spent its time ([`Timing`]), how its attempts ended and the files its
/// commit changed. Its output, and its evidence's commands and outputs, are never kept.
fn took_in(execution: &mut Execution, delivered: &Delivered) {
    if let Some(named) = &delivered.model {
        // As its member names them: kept as the ledger keeps any name.
        let (model, effort) = crate::retro::model_and_effort(named);
        let kept = |name: Option<String>| name.map(|name| clean(&name)).filter(|n| !n.is_empty());
        if let Some(model) = kept(model) {
            execution.model = Some(model);
        }
        if let Some(effort) = kept(effort) {
            execution.effort = Some(effort);
        }
    }
    execution.usage = delivered
        .usage
        .as_ref()
        .map(Usage::of)
        .filter(|usage| !usage.is_empty());
    if execution.rounds.is_empty() {
        for timed in delivered.timing.iter().take(MAX_ATTEMPTS as usize) {
            if let Some(attempt) = attempt_mut(&mut execution.attempts, timed.attempt) {
                attempt.timing.get_or_insert_with(|| Timing::of(timed));
            }
        }
    }
    let Some(evidence) = delivered.evidence.as_ref().filter(|_| delivered.verified) else {
        return;
    };
    if evidence.kind != EvidenceKind::Approval
        && execution.rounds.is_empty()
        && (1..=MAX_ATTEMPTS).contains(&evidence.attempts)
    {
        for n in 1..evidence.attempts {
            attempt_mut(&mut execution.attempts, n);
        }
        if let Some(last) = attempt_mut(&mut execution.attempts, evidence.attempts) {
            if last.checks.is_empty() {
                last.checks = evidence
                    .checks
                    .iter()
                    .take(MAX_CHECKS)
                    .map(CheckRun::of)
                    .collect();
            }
            last.end.get_or_insert(if delivered.stopped.is_some() {
                AttemptEnd::Interrupted
            } else if evidence.checks_passed() {
                AttemptEnd::Finished
            } else {
                AttemptEnd::ChecksFailed
            });
        }
    }
    if let Some(git) = evidence.git.as_ref().filter(|git| !git.files.is_empty()) {
        execution.files_changed = u64::try_from(git.files.len()).unwrap_or(u64::MAX);
        execution.docs_only = Some(git.files.iter().all(|f| is_documentation(f)));
        execution.committed = true;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::evidence::{CheckResult, Evidence, GitCommit};
    use crate::protocol::Activity;
    use crate::pulls::retry::PullRef;
    use crate::retro::{Check, PullRound};

    const S: u64 = 1000;

    /// A fake run's clock, which the test moves on.
    #[derive(Clone)]
    struct Time(Arc<AtomicU64>);

    impl Time {
        fn new() -> Self {
            Self(Arc::new(AtomicU64::new(1_800_000_000_000)))
        }

        fn clock(&self) -> Clock {
            let now = self.0.clone();
            Arc::new(move || now.load(Ordering::SeqCst))
        }

        fn pass(&self, secs: u64) {
            self.0.fetch_add(secs * S, Ordering::SeqCst);
        }
    }

    fn said(phase: Phase, text: &str) -> Progress {
        Progress::new(phase, text)
    }

    fn on_attempt(n: u32, phase: Phase, text: &str) -> Progress {
        Progress {
            attempt: Some(n),
            attempts: Some(2),
            ..Progress::new(phase, text)
        }
    }

    fn running(peer: &str, progress: Option<Progress>) -> StepState {
        StepState::Running {
            peer: peer.into(),
            progress,
        }
    }

    fn done(peer: &str) -> StepState {
        StepState::Done {
            peer: peer.into(),
            output: "done".into(),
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

    fn used(premium: f64, input: u64) -> crate::llm::Usage {
        crate::llm::Usage {
            premium_requests: Some(premium),
            input_tokens: Some(input),
            ..crate::llm::Usage::default()
        }
    }

    fn delivered(ok: bool, usage: crate::llm::Usage) -> anyhow::Result<Delivered> {
        Ok(Delivered {
            ok,
            output: "what the work said".into(),
            usage: Some(usage),
            ..Delivered::default()
        })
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

    /// A split of `parts` and `checks`, in seconds.
    fn split(parts: &[(Part, u64)], checks: &[(&str, u64)]) -> Split {
        let mut split = Split::default();
        for (part, secs) in parts {
            split.add(*part, None, secs * S);
        }
        for (name, secs) in checks {
            split.add(Part::Checks, Some(name), secs * S);
        }
        split
    }

    /// A run tracked on acme/app#10, with `steps`' issues.
    fn tracked(steps: &[(&str, u64)]) -> TrackedRun {
        let issue = |number: u64| IssueRef {
            number,
            url: format!("https://github.com/acme/app/issues/{number}"),
        };
        TrackedRun {
            repo: Some("acme/app".into()),
            issue: Some(issue(10)),
            steps: steps
                .iter()
                .map(|(step, number)| ((*step).to_owned(), issue(*number)))
                .collect(),
            ..TrackedRun::default()
        }
    }

    /// Run `run`'s record of `plan`, its steps as `states` has them, tracked with `issues`.
    fn record(
        run: &str,
        plan: &Plan,
        states: &[(&str, StepState)],
        issues: &[(&str, u64)],
    ) -> RunRecord {
        let states = states
            .iter()
            .map(|(id, state)| ((*id).to_owned(), state.clone()))
            .collect();
        let mut record = RunRecord::new("boss", "boss-id", "the plan", plan, &states, 0);
        record.id = run.into();
        record.tracked = Some(tracked(issues));
        record
    }

    /// Step `id` of the run `ledger` keeps, placed on `member` as task `task`: its model works
    /// `secs` on one attempt, then its task ends with `result` as `end` says.
    #[allow(clippy::too_many_arguments)]
    fn run_step(
        ledger: &Ledger,
        time: &Time,
        id: &str,
        member: &str,
        task: u64,
        secs: u64,
        result: anyhow::Result<Delivered>,
        end: TaskEnd,
    ) {
        ledger.state(id, &running(member, None));
        ledger.placed(id, member, Some(task));
        let mut report = ledger.watching(id, |_| {});
        report(on_attempt(
            1,
            Phase::Running,
            "attempt 1 of 2: the model is working",
        ));
        time.pass(secs);
        ledger.task_ended(id, member, &result, end, None);
    }

    /// Every split `ledger` keeps adds up: each step's in each run, each execution's, round's
    /// and attempt's, and the totals of each step, run and issue.
    fn assert_adds_up(ledger: &RunLedger) {
        let mut splits: Vec<(String, &Split)> = vec![("the totals".into(), &ledger.totals.time)];
        for (run, totals) in &ledger.runs {
            splits.push((format!("run {run}"), &totals.time));
        }
        for (issue, totals) in &ledger.issues {
            splits.push((format!("issue {issue}"), &totals.time));
        }
        for (id, step) in &ledger.steps {
            splits.push((format!("step {id}"), &step.totals.time));
            for (run, split) in &step.time {
                splits.push((format!("step {id} in run {run}"), split));
            }
            for (at, execution) in step.executions.iter().enumerate() {
                let it = format!("step {id}'s execution {at}");
                splits.push((it.clone(), &execution.split));
                for attempt in &execution.attempts {
                    splits.push((format!("{it}'s attempt {}", attempt.n), &attempt.split));
                }
                for round in &execution.rounds {
                    splits.push((format!("{it}'s round {}", round.n), &round.split));
                    for attempt in &round.attempts {
                        let what = format!("{it}'s round {}'s attempt {}", round.n, attempt.n);
                        splits.push((what, &attempt.split));
                    }
                }
            }
        }
        for (what, split) in splits {
            assert!(split.adds_up(), "{what}: {split:?}");
        }
    }

    /// Issue #2267: a fake run's ledger splits each step's wall time, from when the step can
    /// start until it ends, into the plan's waits, a free slot, its member, its model and each
    /// check by name; in the step, its placement on a member and each of its attempts the parts
    /// add up to the whole, and the totals of the run and of each issue add up its steps'. It
    /// keeps each attempt's end, checks and model activity, the model its task's result names
    /// (else the one its step asks for), its committed files and its usage, without a cost the
    /// result didn't give.
    #[test]
    fn a_fake_runs_wall_time_is_split_and_adds_up_for_each_step_placement_and_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let time = Time::new();
        let plan = Plan::parse(
            "build @w1:app Build it\n\
             docs after build @w2:app model=claude-sonnet-5.5 Write the docs",
        )
        .unwrap();
        let issues = [("build", 11), ("docs", 12)];
        let pauses = RunPauses::default();
        let ledger = Ledger::open_with(dir.path(), "r1", None, time.clock());
        ledger.tracked(&tracked(&issues));
        ledger.begin(&plan, &pauses);
        ledger.state("build", &StepState::Waiting);
        ledger.state("docs", &StepState::Waiting);
        time.pass(1);
        // Every member's folder is busy: it waits at the boss for one.
        let folder = Progress {
            waiting: Some(Waiting::Folder),
            ..said(Phase::Queued, "waiting for a free app folder on #devs")
        };
        ledger.state("build", &StepState::WaitingForPeer { progress: folder });
        time.pass(4);
        let sent = said(Phase::Queued, "sent to w1: waiting for it to start");
        ledger.state("build", &running("w1", Some(sent)));
        ledger.placed("build", "w1", Some(1));
        let mut report = ledger.watching("build", |_| {});
        time.pass(2);
        report(said(
            Phase::Queued,
            "waiting for a free slot on w1 (1 task ahead)",
        ));
        time.pass(3);
        let working = on_attempt(1, Phase::Running, "attempt 1 of 2: the model is working");
        report(working.clone());
        report(Progress {
            activity: Some(Activity {
                tool_calls: 12,
                edits: 3,
                files: vec!["src/lib.rs".into(), "docs/guide.md".into()],
                ..Activity::default()
            }),
            ..working
        });
        time.pass(20);
        report(on_attempt(
            1,
            Phase::Checking,
            "attempt 1 of 2: running check fmt (1 of 2)",
        ));
        time.pass(5);
        report(on_attempt(
            1,
            Phase::Checking,
            "attempt 1 of 2: running check test (2 of 2); fmt passed",
        ));
        time.pass(30);
        for (name, passed, millis) in [("fmt", true, 4_800), ("test", false, 29_000)] {
            let check = Check::from(&check(name, passed, millis));
            report(Observation::Check { check }.progress(1, 2));
        }
        let reason = AttemptEnd::ChecksFailed;
        report(Observation::AttemptEnded { reason }.progress(1, 2));
        report(on_attempt(
            2,
            Phase::Running,
            "attempt 2 of 2: the model is working, told what failed (test)",
        ));
        time.pass(15);
        report(said(
            Phase::Reconnecting,
            "lost the connection to w1; waiting up to 600 s for it to come back",
        ));
        time.pass(7);
        report(on_attempt(
            2,
            Phase::Checking,
            "attempt 2 of 2: running check test (1 of 1)",
        ));
        time.pass(12);
        let key = iroh::SecretKey::generate();
        let mut evidence = Evidence::new(EvidenceKind::Task, "w1", key.public(), key.public(), 1);
        evidence.attempts = 2;
        evidence.checks = vec![check("fmt", true, 4_700), check("test", true, 11_000)];
        evidence.git = Some(GitCommit {
            branch: "p2p/boss/1-1".into(),
            base: "base".into(),
            commit: Some("c1".into()),
            files: vec!["src/lib.rs".into(), "README.md".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        let built = Ok(Delivered {
            ok: true,
            output: "built it".into(),
            evidence: Some(evidence),
            verified: true,
            model: Some("claude-opus-5.5 (high reasoning)".into()),
            usage: Some(crate::llm::Usage {
                input_tokens: Some(1_000),
                cached_input_tokens: Some(400),
                output_tokens: Some(200),
                premium_requests: Some(15.0),
                ..crate::llm::Usage::default()
            }),
            ..Delivered::default()
        });
        ledger.task_ended("build", "w1", &built, TaskEnd::Finished, None);
        ledger.state("build", &done("w1"));
        // Its owner pauses the plan a while before its next step starts.
        pauses.pause_plan("you");
        ledger.tick();
        time.pass(6);
        pauses.resume_plan();
        ledger.tick();
        time.pass(1);
        let usage = crate::llm::Usage {
            input_tokens: Some(500),
            output_tokens: Some(100),
            cost_usd: Some(0.25),
            ..crate::llm::Usage::default()
        };
        let wrote = delivered(true, usage);
        run_step(&ledger, &time, "docs", "w2", 2, 9, wrote, TaskEnd::Finished);
        ledger.state("docs", &done("w2"));
        let states = [("build", done("w1")), ("docs", done("w2"))];
        ledger.finish(&record("r1", &plan, &states, &issues));

        let saved = RunLedger::load(dir.path(), "r1").unwrap();
        assert_adds_up(&saved);
        assert_eq!(saved.version, VERSION);
        assert!(saved.finished_unix_ms.is_some());
        assert!(saved.steps.values().all(|step| step.open.is_none()));
        let build = &saved.steps["build"];
        let checks = [("fmt", 5), ("test", 42)];
        let parts = [
            (Part::Other, 1),
            (Part::Slot, 9),
            (Part::Model, 35),
            (Part::Member, 7),
        ];
        assert_eq!(build.time["r1"], split(&parts, &checks));
        assert_eq!(build.time["r1"].wall_ms, 99 * S);
        let [execution] = build.executions.as_slice() else {
            panic!("{:?}", build.executions);
        };
        let parts = [(Part::Slot, 5), (Part::Model, 35), (Part::Member, 7)];
        assert_eq!(execution.split, split(&parts, &checks));
        assert_eq!(
            (execution.member.as_str(), execution.task, execution.end),
            ("w1", Some(1), Some(TaskEnd::Finished))
        );
        assert_eq!(
            (execution.model.as_deref(), execution.effort.as_deref()),
            (Some("claude-opus-5.5"), Some("high"))
        );
        assert_eq!(
            (
                execution.tool_calls,
                execution.edits,
                execution.files_changed
            ),
            (12, 3, 2)
        );
        assert_eq!(
            (execution.docs_only, execution.committed),
            (Some(false), true)
        );
        let usage = Usage {
            input_tokens: Some(1_000),
            cached_input_tokens: Some(400),
            output_tokens: Some(200),
            premium_requests: Some(15.0),
            cost_usd: None,
        };
        assert_eq!(execution.usage.as_ref(), Some(&usage));
        let [first, second] = execution.attempts.as_slice() else {
            panic!("{:?}", execution.attempts);
        };
        assert_eq!(
            first.split,
            split(&[(Part::Model, 20)], &[("fmt", 5), ("test", 30)])
        );
        assert_eq!(first.end, Some(AttemptEnd::ChecksFailed));
        let ran = |checks: &[(&str, u64, bool)]| -> Vec<CheckRun> {
            checks
                .iter()
                .map(|(name, millis, passed)| CheckRun {
                    name: (*name).into(),
                    millis: *millis,
                    passed: *passed,
                })
                .collect()
        };
        assert_eq!(
            first.checks,
            ran(&[("fmt", 4_800, true), ("test", 29_000, false)])
        );
        assert_eq!(
            (
                first.tool_calls,
                first.edits,
                first.files_changed,
                first.docs_only
            ),
            (12, 3, 2, Some(false))
        );
        let parts = [(Part::Model, 15), (Part::Member, 7)];
        assert_eq!(second.split, split(&parts, &[("test", 12)]));
        assert_eq!(second.end, Some(AttemptEnd::Finished));
        assert_eq!(
            second.checks,
            ran(&[("fmt", 4_700, true), ("test", 11_000, true)])
        );

        let docs = &saved.steps["docs"];
        let parts = [(Part::PlanWaits, 6), (Part::Other, 1), (Part::Model, 9)];
        assert_eq!(docs.time["r1"], split(&parts, &[]));
        let [execution] = docs.executions.as_slice() else {
            panic!("{:?}", docs.executions);
        };
        assert_eq!(execution.model.as_deref(), Some("claude-sonnet-5.5"));
        assert_eq!(execution.split, split(&[(Part::Model, 9)], &[]));
        assert_eq!(
            execution
                .usage
                .as_ref()
                .map(|u| (u.premium_requests, u.cost_usd)),
            Some((None, Some(0.25)))
        );

        let parts = [
            (Part::PlanWaits, 6),
            (Part::Slot, 9),
            (Part::Member, 7),
            (Part::Model, 44),
            (Part::Other, 2),
        ];
        assert_eq!(saved.totals.time, split(&parts, &checks));
        assert_eq!(saved.totals.time.wall_ms, 115 * S);
        assert_eq!((saved.totals.executions, saved.totals.attempts), (2, 3));
        let all = Usage {
            input_tokens: Some(1_500),
            cached_input_tokens: Some(400),
            output_tokens: Some(300),
            premium_requests: Some(15.0),
            cost_usd: Some(0.25),
        };
        assert_eq!(saved.totals.usage, all);
        assert_eq!(
            saved.runs,
            BTreeMap::from([("r1".into(), saved.totals.clone())])
        );
        assert_eq!(saved.own(), saved.totals);
        assert_eq!(saved.issue.as_deref(), Some("acme/app#10"));
        let issues = BTreeMap::from([
            ("acme/app#10".to_owned(), saved.totals.clone()),
            ("acme/app#11".to_owned(), build.totals.clone()),
            ("acme/app#12".to_owned(), docs.totals.clone()),
        ]);
        assert_eq!(saved.issues, issues);
    }

    /// Issue #2267: a task's usage counts once, from its result: not again for each of its
    /// attempts or its pull request's rounds, nor when its result comes again after the boss
    /// restarted. A run that goes on after a restart continues its ledger: the task it takes up
    /// again goes on as it was, its time across the restart counting as what it went to then.
    #[test]
    fn usage_counts_once_across_attempts_rounds_and_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let time = Time::new();
        let plan = Plan::parse(
            "build @w1:app Build it\n\
             ship after build pr @w1:app\n\
             check after ship @w2:app Check it",
        )
        .unwrap();
        let pauses = RunPauses::default();
        let start = |ledger: &Ledger, build: StepState| {
            ledger.begin(&plan, &pauses);
            ledger.state("build", &build);
            ledger.state("ship", &StepState::Waiting);
            ledger.state("check", &StepState::Waiting);
        };
        let ledger = Ledger::open_with(dir.path(), "r1", None, time.clock());
        start(&ledger, StepState::Waiting);
        // Two attempts, one result.
        ledger.state("build", &running("w1", None));
        ledger.placed("build", "w1", Some(1));
        let mut report = ledger.watching("build", |_| {});
        for (n, reason) in [(1, AttemptEnd::ChecksFailed), (2, AttemptEnd::Finished)] {
            report(on_attempt(n, Phase::Running, "the model is working"));
            time.pass(10);
            report(Observation::AttemptEnded { reason }.progress(n, 2));
        }
        let built = delivered(true, used(15.0, 1_000));
        ledger.task_ended("build", "w1", &built, TaskEnd::Finished, None);
        ledger.state("build", &done("w1"));
        // A pull request step: a CI round, then the boss restarts while CI runs again.
        ledger.state("ship", &running("w1", None));
        ledger.placed("ship", "w1", Some(2));
        let mut report = ledger.watching("ship", |_| {});
        let pull = PullRef {
            number: 5,
            url: "https://github.com/acme/app/pull/5".into(),
        };
        let on_pull = |progress: Progress, waiting: Option<Waiting>| Progress {
            pull: Some(pull.clone()),
            waiting,
            ..progress
        };
        let checks_run = |what: &str| {
            let text = format!("pull request #5: waiting for GitHub checks{what}");
            on_pull(said(Phase::PullRequest, &text), Some(Waiting::Github))
        };
        report(checks_run(""));
        time.pass(60);
        let fixing = "CI fix 1 of 3 · attempt 1 of 2: the model is working";
        report(on_pull(on_attempt(1, Phase::Running, fixing), None));
        time.pass(10);
        let testing = "CI fix 1 of 3 · attempt 1 of 2: running check test (1 of 1)";
        report(on_pull(on_attempt(1, Phase::Checking, testing), None));
        time.pass(5);
        report(Progress {
            pull_round: Some(PullRound::ci(vec!["test".into()], true)),
            ..checks_run(" on `abc1234` (CI fix)")
        });
        time.pass(30);
        drop((report, ledger));
        time.pass(20);
        // The run goes on after the restart with its ledger, and takes its task up again.
        let ledger = Ledger::open_with(dir.path(), "r1", None, time.clock());
        start(&ledger, done("w1"));
        let again = said(Phase::Running, "taken up again after this agent restarted");
        ledger.state("ship", &running("w1", Some(again)));
        ledger.placed("ship", "w1", Some(2));
        let mut report = ledger.watching("ship", |_| {});
        report(checks_run(""));
        time.pass(40);
        let reviewing = "review · attempt 1 of 2: the model is working";
        report(on_pull(on_attempt(1, Phase::Running, reviewing), None));
        time.pass(8);
        let ready = on_pull(
            said(Phase::PullRequest, "pull request #5: ready to merge"),
            Some(Waiting::Merge),
        );
        report(Progress {
            pull_round: Some(PullRound::review(true)),
            ..ready
        });
        time.pass(12);
        let merged = delivered(true, used(30.0, 5_000));
        ledger.task_ended("ship", "w1", &merged, TaskEnd::Finished, None);
        // The boss stopped again before its run took that result in: it comes again.
        drop((report, ledger));
        let ledger = Ledger::open_with(dir.path(), "r1", None, time.clock());
        start(&ledger, done("w1"));
        ledger.state("ship", &running("w1", None));
        ledger.placed("ship", "w1", Some(2));
        ledger.task_ended("ship", "w1", &merged, TaskEnd::Finished, None);
        ledger.state("ship", &done("w1"));
        let failed = delivered(false, used(15.0, 2_000));
        run_step(
            &ledger,
            &time,
            "check",
            "w2",
            3,
            20,
            failed,
            TaskEnd::Failed,
        );
        let check_failed = StepState::failed(Some("w2".into()), "its checks failed".into());
        ledger.state("check", &check_failed);
        let states = [
            ("build", done("w1")),
            ("ship", done("w1")),
            ("check", check_failed),
        ];
        ledger.finish(&record("r1", &plan, &states, &[]));

        let saved = RunLedger::load(dir.path(), "r1").unwrap();
        assert_adds_up(&saved);
        let build = &saved.steps["build"];
        assert_eq!((build.totals.executions, build.totals.attempts), (1, 2));
        let ends: Vec<_> = build.executions[0].attempts.iter().map(|a| a.end).collect();
        assert_eq!(
            ends,
            [Some(AttemptEnd::ChecksFailed), Some(AttemptEnd::Finished)]
        );
        assert_eq!(build.totals.usage, Usage::of(&used(15.0, 1_000)));
        let ship = &saved.steps["ship"];
        let [execution] = ship.executions.as_slice() else {
            panic!("{:?}", ship.executions);
        };
        assert!(execution.resumed_after_restart && execution.pull_request);
        assert_eq!(execution.end, Some(TaskEnd::Finished));
        let rounds: Vec<_> = execution
            .rounds
            .iter()
            .map(|r| {
                (
                    r.n,
                    r.kind,
                    r.failing_checks.clone(),
                    r.pushed,
                    r.split.clone(),
                )
            })
            .collect();
        assert_eq!(
            rounds,
            [
                (
                    1,
                    Some(RoundKind::Ci),
                    vec!["test".to_owned()],
                    true,
                    split(&[(Part::Model, 10)], &[("test", 5)])
                ),
                (
                    2,
                    Some(RoundKind::Review),
                    Vec::new(),
                    true,
                    split(&[(Part::Model, 8)], &[])
                ),
            ]
        );
        // Its pull request's CI before, between and after its rounds, the time the boss was
        // stopped counting as it did then.
        let parts = [(Part::Ci, 60 + 30 + 20 + 40 + 12), (Part::Model, 18)];
        assert_eq!(execution.split, split(&parts, &[("test", 5)]));
        assert_eq!(ship.totals.usage, Usage::of(&used(30.0, 5_000)));
        assert_eq!((ship.totals.rounds, ship.totals.attempts), (2, 2));
        assert!(ship.events.is_empty(), "{:?}", ship.events);
        assert_eq!(saved.totals.usage.premium_requests, Some(60.0));
        assert_eq!(saved.totals.usage.input_tokens, Some(8_000));
        assert_eq!(saved.steps["check"].ended, Some(StepEnd::Failed));
    }

    /// Issue #2267: a run that resumes a stopped one goes on from that run's ledger: what each
    /// run recorded stays under its id, nothing the earlier run counted counts again, even for a
    /// task the new run gives the same id, and the totals per step, per run and per issue say
    /// so. The earlier run's own ledger stays as it was.
    #[test]
    fn a_resumed_run_goes_on_from_its_runs_ledger_with_totals_per_step_run_and_issue() {
        let dir = tempfile::tempdir().unwrap();
        let time = Time::new();
        let plan =
            Plan::parse("build @w1:app Build it\ncheck after build @w2:app Check it").unwrap();
        let pauses = RunPauses::default();
        let issues = [("build", 11), ("check", 13)];
        let ledger = Ledger::open_with(dir.path(), "r1", None, time.clock());
        ledger.tracked(&tracked(&issues));
        ledger.begin(&plan, &pauses);
        ledger.state("build", &StepState::Waiting);
        ledger.state("check", &StepState::Waiting);
        let built = delivered(true, used(15.0, 1_000));
        run_step(
            &ledger,
            &time,
            "build",
            "w1",
            1,
            30,
            built,
            TaskEnd::Finished,
        );
        ledger.state("build", &done("w1"));
        let failed = delivered(false, used(15.0, 2_000));
        run_step(
            &ledger,
            &time,
            "check",
            "w2",
            2,
            20,
            failed,
            TaskEnd::Failed,
        );
        let check_failed = StepState::failed(Some("w2".into()), "its checks failed".into());
        ledger.state("check", &check_failed);
        let states = [("build", done("w1")), ("check", check_failed)];
        ledger.finish(&record("r1", &plan, &states, &issues));
        let earlier = RunLedger::load(dir.path(), "r1").unwrap();
        time.pass(3_600);
        // It resumes run r1: build is reused, check runs again.
        let ledger = Ledger::open_with(dir.path(), "r2", Some("r1"), time.clock());
        ledger.tracked(&tracked(&issues));
        ledger.begin(&plan, &pauses);
        ledger.state("build", &done("w1"));
        ledger.state("check", &StepState::Waiting);
        time.pass(2);
        let checked = delivered(true, used(15.0, 3_000));
        run_step(
            &ledger,
            &time,
            "check",
            "w3",
            2,
            25,
            checked,
            TaskEnd::Finished,
        );
        ledger.state("check", &done("w3"));
        let states = [("build", done("w1")), ("check", done("w3"))];
        ledger.finish(&record("r2", &plan, &states, &issues));

        let saved = RunLedger::load(dir.path(), "r2").unwrap();
        assert_adds_up(&saved);
        assert_eq!(
            (saved.run.as_str(), saved.resumes.as_deref()),
            ("r2", Some("r1"))
        );
        assert_eq!(saved.started_unix_ms, earlier.started_unix_ms);
        let premium = |totals: &Totals| totals.usage.premium_requests;
        assert_eq!(saved.runs["r1"], earlier.runs["r1"]);
        assert_eq!(premium(&saved.runs["r1"]), Some(30.0));
        assert_eq!(premium(&saved.runs["r2"]), Some(15.0));
        assert_eq!(saved.own(), saved.runs["r2"]);
        assert_eq!(premium(&saved.totals), Some(45.0));
        assert_eq!(saved.totals.usage.input_tokens, Some(6_000));
        let check = &saved.steps["check"];
        let placed: Vec<_> = check
            .executions
            .iter()
            .map(|e| (e.run.as_str(), e.member.as_str(), e.task, e.end))
            .collect();
        assert_eq!(
            placed,
            [
                ("r1", "w2", Some(2), Some(TaskEnd::Failed)),
                ("r2", "w3", Some(2), Some(TaskEnd::Finished))
            ]
        );
        assert_eq!(check.time["r1"], split(&[(Part::Model, 20)], &[]));
        let parts = [(Part::Other, 2), (Part::Model, 25)];
        assert_eq!(check.time["r2"], split(&parts, &[]));
        assert_eq!(
            (check.totals.executions, check.totals.time.wall_ms),
            (2, 47 * S)
        );
        assert_eq!(premium(&check.totals), Some(30.0));
        assert_eq!(check.ended, Some(StepEnd::Done));
        assert_eq!(saved.steps["build"].executions.len(), 1);
        // The run's issue has all its steps, each step's issue its own.
        assert_eq!(saved.issues["acme/app#10"], saved.totals);
        assert_eq!(saved.issues["acme/app#11"], saved.steps["build"].totals);
        assert_eq!(saved.issues["acme/app#13"], check.totals);
        assert_eq!(premium(&saved.issues["acme/app#11"]), Some(15.0));
        // The run it resumes keeps its own ledger as it was.
        assert_eq!(RunLedger::load(dir.path(), "r1"), Some(earlier));
        let listed: Vec<String> = RunLedger::list(dir.path())
            .into_iter()
            .map(|ledger| ledger.run)
            .collect();
        assert_eq!(listed, ["r2", "r1"]);
    }

    /// Issue #2267: the ledger keeps no prompt or output, no tool argument or file path, and
    /// nothing of other people's tasks: a fake run whose prompts, member's words, model's notes
    /// and files, checks' commands and outputs, round reports, results and errors carry marked
    /// text keeps none of it, only its counts, names and kinds.
    #[test]
    fn a_prompt_and_an_output_never_reach_the_ledger() {
        const MARK: &str = "MARKED-7f3a";
        let dir = tempfile::tempdir().unwrap();
        let time = Time::new();
        let plan = Plan::parse(&format!(
            "build @w1:app Build it {MARK}-prompt\n\
             ship after build pr @w1:app\n\
             fix after ship @w2:app Fix it {MARK}-prompt"
        ))
        .unwrap();
        let pauses = RunPauses::default();
        let ledger = Ledger::open_with(dir.path(), "r1", None, time.clock());
        ledger.begin(&plan, &pauses);
        for id in ["build", "ship", "fix"] {
            ledger.state(id, &StepState::Waiting);
        }
        let others = format!("waiting for w3's app folder: plan 402's {MARK}-others is using it");
        let folder = Progress {
            waiting: Some(Waiting::Folder),
            ..said(Phase::Queued, &others)
        };
        ledger.state("build", &StepState::WaitingForPeer { progress: folder });
        time.pass(3);
        let moved = said(Phase::Running, &format!("moved here: {MARK}-why"));
        ledger.state("build", &running("w1", Some(moved)));
        ledger.placed("build", "w1", Some(1));
        let mut report = ledger.watching("build", |_| {});
        report(Progress {
            activity: Some(Activity {
                tool_calls: 3,
                edits: 1,
                files: vec![format!("{MARK}-path/a.rs")],
                note: Some(format!("{MARK}-note")),
                ..Activity::default()
            }),
            ..on_attempt(1, Phase::Running, &format!("attempt 1 of 2: {MARK}-doing"))
        });
        time.pass(5);
        let text = format!("attempt 1 of 2: running check test (1 of 1); {MARK}-earlier");
        report(on_attempt(1, Phase::Checking, &text));
        time.pass(5);
        let mut test = check("test", false, 5_000);
        test.command = format!("{MARK}-command");
        test.output = format!("{MARK}-check-output");
        report(
            Observation::Check {
                check: Check::from(&test),
            }
            .progress(1, 2),
        );
        let key = iroh::SecretKey::generate();
        let mut evidence = Evidence::new(EvidenceKind::Task, "w1", key.public(), key.public(), 1);
        evidence.attempts = 1;
        evidence.checks = vec![test];
        evidence.git = Some(GitCommit {
            branch: format!("p2p/{MARK}-branch"),
            base: "base".into(),
            commit: Some(format!("{MARK}-commit")),
            files: vec![format!("{MARK}-path/a.rs")],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        let stopped = Ok(Delivered {
            ok: false,
            output: format!("{MARK}-output"),
            evidence: Some(evidence),
            verified: true,
            patch: Some(format!("{MARK}-patch")),
            stopped: Some(format!("{MARK}-stopped")),
            model: Some("claude-opus-5.5".into()),
            usage: Some(used(15.0, 100)),
            ..Delivered::default()
        });
        ledger.task_ended("build", "w1", &stopped, TaskEnd::Stopped, None);
        ledger.state("build", &running("w2", None));
        ledger.placed("build", "w2", Some(2));
        let error = Err(anyhow::anyhow!("{MARK}-error"));
        ledger.task_ended("build", "w2", &error, TaskEnd::Moved, Some(Reason::Boss));
        let output = format!("{MARK}-output");
        let did = Ok(Delivered {
            ok: true,
            output: output.clone(),
            ..Delivered::default()
        });
        ledger.state("build", &running("w3", None));
        ledger.placed("build", "w3", Some(3));
        ledger.task_ended("build", "w3", &did, TaskEnd::Finished, None);
        let built = StepState::Done {
            peer: "w3".into(),
            output,
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        ledger.state("build", &built);
        // A pull request step's round, as its member posted it on the pull request.
        ledger.state("ship", &running("w1", None));
        ledger.placed("ship", "w1", Some(4));
        let mut report = ledger.watching("ship", |_| {});
        let pull = Some(PullRef {
            number: 5,
            url: "https://github.com/acme/app/pull/5".into(),
        });
        report(Progress {
            pull: pull.clone(),
            ..on_attempt(1, Phase::Running, &format!("CI fix: {MARK}-fixing"))
        });
        time.pass(4);
        report(Progress {
            pull: pull.clone(),
            waiting: Some(Waiting::Github),
            last_round: Some(format!("{MARK}-report")),
            notice: Some(format!("{MARK}-notice")),
            pull_round: Some(PullRound::ci(vec!["test".into()], true)),
            ..said(Phase::PullRequest, &format!("{MARK}-waiting"))
        });
        let merged = Ok(Delivered {
            ok: true,
            output: format!("Pull request #5 was merged: {MARK}-output"),
            ..Delivered::default()
        });
        ledger.task_ended("ship", "w1", &merged, TaskEnd::Finished, None);
        ledger.state("ship", &done("w1"));
        let failed = StepState::failed(Some("w2".into()), format!("{MARK}-failure"));
        ledger.state(
            "fix",
            &StepState::WaitingForPeer {
                progress: said(Phase::PeerPaused, &format!("{MARK}-paused")),
            },
        );
        ledger.state("fix", &failed);
        let states = [("build", built), ("ship", done("w1")), ("fix", failed)];
        ledger.finish(&record("r1", &plan, &states, &[]));

        let text = std::fs::read_to_string(RunLedger::path(dir.path(), "r1")).unwrap();
        assert!(!text.contains(MARK), "{text}");
        let saved: RunLedger = serde_json::from_str(&text).unwrap();
        let build = &saved.steps["build"];
        let attempt = &build.executions[0].attempts[0];
        assert_eq!(
            (attempt.tool_calls, attempt.edits, attempt.files_changed),
            (3, 1, 1)
        );
        let test = CheckRun {
            name: "test".into(),
            millis: 5_000,
            passed: false,
        };
        assert_eq!(attempt.checks, [test]);
        let ends: Vec<_> = build.executions.iter().map(|e| e.end).collect();
        assert_eq!(
            ends,
            [
                Some(TaskEnd::Stopped),
                Some(TaskEnd::Moved),
                Some(TaskEnd::Finished)
            ]
        );
        let moved: Vec<_> = build
            .events
            .iter()
            .map(|e| (e.kind, e.member.as_str(), e.reason))
            .collect();
        assert_eq!(moved, [(EventKind::Moved, "w2", Reason::Boss)]);
        let round = &saved.steps["ship"].executions[0].rounds[0];
        assert_eq!(
            (round.kind, round.failing_checks.as_slice()),
            (Some(RoundKind::Ci), ["test".to_owned()].as_slice())
        );
    }

    /// Issue #2470: each attempt's timing that a task's result carries reaches the ledger as
    /// its totals only: tool calls' time by kind, shell commands' by class, the model turns'
    /// time with their retries and rate-limit waits, the machine's load and the checks' build
    /// and run times. Each call and turn, and an attempt the task can't have had, aren't kept;
    /// a CPU reading over 100% and a time longer than a week are brought within bounds. An
    /// older ledger without timing, or with one this version can't read, loads without it.
    #[test]
    fn each_attempts_timing_reaches_the_ledger_as_its_totals_only() {
        use crate::llm::timing::{ModelTurn, ToolCall};
        let dir = tempfile::tempdir().unwrap();
        let time = Time::new();
        let plan = Plan::parse("build @w1:app Build it").unwrap();
        let ledger = Ledger::open_with(dir.path(), "r1", None, time.clock());
        ledger.begin(&plan, &RunPauses::default());
        let total = |calls, ms| Total { calls, ms };
        let shell = ToolCall {
            kind: ToolKind::Shell,
            class: Some(ShellClass::Test),
            ms: 240 * S,
        };
        let turn = ModelTurn {
            first_token_ms: Some(2 * S),
            ms: 30 * S,
            retries: 1,
            rate_limit_wait_ms: 20 * S,
        };
        let provider = ProviderTime {
            turns: 2,
            ms: 60 * S,
            first_token_ms: 4 * S,
            retries: 1,
            rate_limit_wait_ms: 20 * S,
        };
        let load = Load {
            samples: 10,
            cpu_avg: Some(140),
            cpu_peak: Some(250),
            cpu_busy: 12,
            cpu_samples: 10,
            memory_available_avg: Some(4 << 30),
            memory_available_min: Some(2 << 30),
            other_tasks_sum: 20,
            other_tasks_peak: 3,
            task_samples: 10,
        };
        let timed = AttemptTiming {
            attempt: 1,
            model_ms: 600 * S,
            calls: vec![shell; 3],
            kinds: BTreeMap::from([
                (ToolKind::Shell, total(3, 720 * S)),
                (ToolKind::Edit, total(4, 9 * S)),
            ]),
            shell: BTreeMap::from([(ShellClass::Test, total(3, LONGEST_MS + 1))]),
            turns: vec![turn; 2],
            provider: Some(provider),
            load: Some(load),
            checks: vec![CheckTime {
                name: "test".into(),
                ms: 90 * S,
                build_ms: Some(60 * S),
                run_ms: Some(30 * S),
            }],
        };
        let beyond = AttemptTiming {
            attempt: MAX_ATTEMPTS + 1,
            ..timed.clone()
        };
        ledger.state("build", &running("w1", None));
        ledger.placed("build", "w1", Some(1));
        let built = Ok(Delivered {
            ok: true,
            timing: vec![timed, beyond],
            ..Delivered::default()
        });
        ledger.task_ended("build", "w1", &built, TaskEnd::Finished, None);
        ledger.state("build", &done("w1"));
        ledger.finish(&record("r1", &plan, &[("build", done("w1"))], &[]));

        let saved = RunLedger::load(dir.path(), "r1").unwrap();
        let attempts = &saved.steps["build"].executions[0].attempts;
        let kept = Timing {
            model_ms: 600 * S,
            kinds: BTreeMap::from([
                (ToolKind::Shell, total(3, 720 * S)),
                (ToolKind::Edit, total(4, 9 * S)),
            ]),
            shell: BTreeMap::from([(ShellClass::Test, total(3, LONGEST_MS))]),
            provider: Some(provider),
            load: Some(Load {
                cpu_avg: Some(100),
                cpu_peak: Some(100),
                cpu_busy: 10,
                ..load
            }),
            checks: vec![CheckTime {
                name: "test".into(),
                ms: 90 * S,
                build_ms: Some(60 * S),
                run_ms: Some(30 * S),
            }],
        };
        let timings: Vec<_> = attempts.iter().map(|a| (a.n, a.timing.as_ref())).collect();
        assert_eq!(timings, [(1, Some(&kept))]);
        let text = std::fs::read_to_string(RunLedger::path(dir.path(), "r1")).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        let attempt = &json["steps"]["build"]["executions"][0]["attempts"][0]["timing"];
        assert_eq!(
            attempt["kinds"]["shell"],
            serde_json::json!({"calls": 3, "ms": 720_000})
        );
        assert_eq!(attempt["calls"], serde_json::Value::Null, "{attempt}");
        assert_eq!(attempt["turns"], serde_json::Value::Null, "{attempt}");

        // An older ledger's attempt, and one whose timing this version can't read.
        let older: Attempt = serde_json::from_str(r#"{"n": 1}"#).unwrap();
        let unread: Attempt = serde_json::from_str(r#"{"n": 2, "timing": [1, 2]}"#).unwrap();
        assert_eq!((older.n, older.timing), (1, None));
        assert_eq!((unread.n, unread.timing), (2, None));
    }

    /// Issue #2267: a missing, older or malformed ledger fails no run and no reader: reading
    /// one gives none, or as much as an older one or one from a newer version has, the rest as
    /// nothing; a run whose ledger can't be read, or that resumes a run whose ledger can't be,
    /// keeps a new one.
    #[test]
    fn a_missing_older_or_malformed_ledger_fails_no_run_or_reader() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(RunLedger::load(dir.path(), "r1"), None);
        assert_eq!(RunLedger::load(dir.path(), "../r1"), None);
        assert!(RunLedger::list(dir.path()).is_empty());
        let write = |run: &str, text: &str| {
            std::fs::create_dir_all(dir.path().join(run)).unwrap();
            std::fs::write(RunLedger::path(dir.path(), run), text).unwrap();
        };
        write("bad", "{ not a ledger");
        assert_eq!(RunLedger::load(dir.path(), "bad"), None);
        write(
            "old",
            r#"{ "run": "old", "steps": { "build": { "kind": "a_new_kind",
                "executions": [{ "run": "old", "member": "w1", "end": "a_new_end",
                    "attempts": [{ "n": 1, "end": "a_new_attempt_end" }],
                    "rounds": [{ "n": 1, "kind": "a_new_round" }] }],
                "events": [{ "run": "old", "at_unix_ms": 1, "kind": "a_new_event",
                    "member": "w1", "reason": "a_new_reason" }],
                "open": { "since_unix_ms": 1, "part": "a_new_part" } } } }"#,
        );
        let old = RunLedger::load(dir.path(), "old").unwrap();
        assert_eq!(old.version, 0);
        let build = &old.steps["build"];
        assert_eq!(build.kind, StepKind::Other);
        let execution = &build.executions[0];
        assert_eq!(execution.end, Some(TaskEnd::Other));
        assert_eq!(execution.attempts[0].end, None);
        assert_eq!(execution.rounds[0].kind, Some(RoundKind::Other));
        assert_eq!(
            (build.events[0].kind, build.events[0].reason),
            (EventKind::Other, Reason::Other)
        );
        assert_eq!(build.open.as_ref().map(|open| open.part), Some(Part::Other));
        assert_eq!(build.totals, Totals::default());
        let time = Time::new();
        let plan = Plan::parse("build @w1:app Build it").unwrap();
        for (run, resumes) in [("bad", None), ("r2", Some("bad")), ("r3", Some("gone"))] {
            write("bad", "{ not a ledger");
            let ledger = Ledger::open_with(dir.path(), run, resumes, time.clock());
            ledger.begin(&plan, &RunPauses::default());
            ledger.state("build", &StepState::Waiting);
            let built = delivered(true, used(1.0, 10));
            run_step(
                &ledger,
                &time,
                "build",
                "w1",
                1,
                10,
                built,
                TaskEnd::Finished,
            );
            ledger.state("build", &done("w1"));
            let saved = RunLedger::load(dir.path(), run).unwrap();
            assert_eq!(
                (saved.version, saved.run.as_str(), saved.resumes.as_deref()),
                (VERSION, run, None)
            );
            assert_eq!(saved.steps["build"].totals.executions, 1, "{run}");
        }
        // A run that keeps none fails nothing either.
        let none = Ledger::default();
        none.begin(&plan, &RunPauses::default());
        none.state("build", &StepState::Waiting);
        run_step(
            &none,
            &time,
            "build",
            "w1",
            1,
            10,
            delivered(true, used(1.0, 10)),
            TaskEnd::Finished,
        );
    }

    /// Issue #2267: a ledger larger than the most read (16 MB), or that isn't a file of its own
    /// (on Unix, a link to a ledger elsewhere, or a run folder a link leads to), is never read,
    /// even when it holds a ledger, so it can't hold up or exhaust the boss that opens it: a run
    /// whose own ledger, or the ledger of the run it resumes, is one starts a new one, which
    /// takes its own large one's place.
    #[test]
    fn a_very_large_or_linked_ledger_is_never_read_and_its_run_keeps_a_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let time = Time::new();
        let plan = Plan::parse("build @w1:app Build it").unwrap();
        let kept = |run: &str| RunLedger {
            version: VERSION,
            run: run.into(),
            started_unix_ms: 1,
            updated_unix_ms: 1,
            ..RunLedger::default()
        };
        // A ledger padded past the most read: its JSON would read as a ledger.
        let large = |run: &str| {
            let mut text = serde_json::to_string(&kept(run)).unwrap();
            let past = usize::try_from(MAX_BYTES).unwrap() + 1 - text.len();
            text.push_str(&" ".repeat(past));
            let path = RunLedger::path(&runs, run);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        large("big");
        large("old-big");
        assert_eq!(RunLedger::load(&runs, "big"), None);
        assert_eq!(RunLedger::read(&RunLedger::path(&runs, "big")), None);
        for (run, resumes) in [("big", None), ("new", Some("old-big"))] {
            let ledger = Ledger::open_with(&runs, run, resumes, time.clock());
            ledger.begin(&plan, &RunPauses::default());
            ledger.state("build", &StepState::Waiting);
            let built = delivered(true, used(1.0, 10));
            run_step(
                &ledger,
                &time,
                "build",
                "w1",
                1,
                10,
                built,
                TaskEnd::Finished,
            );
            ledger.state("build", &done("w1"));
            let saved = RunLedger::load(&runs, run).expect("a new ledger");
            assert_eq!((saved.run.as_str(), saved.resumes.as_deref()), (run, None));
            assert_ne!(saved.started_unix_ms, 1, "{run} went on from the large one");
            assert_eq!(saved.steps["build"].totals.executions, 1, "{run}");
            let written = std::fs::metadata(RunLedger::path(&runs, run)).unwrap();
            assert!(written.len() < MAX_BYTES, "{run}: {}", written.len());
        }
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside");
            for run in ["file-link", "folder-link"] {
                let path = RunLedger::path(&outside, run);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, serde_json::to_vec(&kept(run)).unwrap()).unwrap();
                assert!(RunLedger::load(&outside, run).is_some(), "{run}");
            }
            std::fs::create_dir_all(runs.join("file-link")).unwrap();
            let target = RunLedger::path(&outside, "file-link");
            std::os::unix::fs::symlink(target, RunLedger::path(&runs, "file-link")).unwrap();
            let folder = outside.join("folder-link");
            std::os::unix::fs::symlink(folder, runs.join("folder-link")).unwrap();
            assert_eq!(RunLedger::load(&runs, "file-link"), None);
            assert_eq!(RunLedger::load(&runs, "folder-link"), None);
        }
    }

    /// Issue #2267: the names a member reports, of the checks it runs (in its progress and in
    /// its runtime's observations), of its pull request's failing checks and of its model, are
    /// kept without control characters, so a member can't carry a terminal's escape codes into
    /// `proofkin runs stats`, which prints them.
    #[test]
    fn a_members_control_characters_never_reach_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let time = Time::new();
        let plan = Plan::parse("build @w1:app Build it\nship after build pr @w1:app").unwrap();
        let ledger = Ledger::open_with(dir.path(), "r1", None, time.clock());
        ledger.begin(&plan, &RunPauses::default());
        ledger.state("build", &StepState::Waiting);
        ledger.state("ship", &StepState::Waiting);
        ledger.state("build", &running("w1", None));
        ledger.placed("build", "w1", Some(1));
        let mut report = ledger.watching("build", |_| {});
        let text = "attempt 1 of 2: running check te\u{1b}[2Jst (1 of 1)";
        report(on_attempt(1, Phase::Checking, text));
        time.pass(5);
        let check = Check::from(&check("li\u{7}nt\u{1b}]0;owned\u{7}", true, 4_000));
        report(Observation::Check { check }.progress(1, 2));
        let built = Ok(Delivered {
            ok: true,
            model: Some("claude\u{1b}[31m-opus-5.5 (hi\u{7}gh reasoning)".into()),
            usage: Some(used(1.0, 10)),
            ..Delivered::default()
        });
        ledger.task_ended("build", "w1", &built, TaskEnd::Finished, None);
        ledger.state("build", &done("w1"));
        ledger.state("ship", &running("w1", None));
        ledger.placed("ship", "w1", Some(2));
        let mut report = ledger.watching("ship", |_| {});
        let pull = Some(PullRef {
            number: 5,
            url: "https://github.com/acme/app/pull/5".into(),
        });
        report(Progress {
            pull: pull.clone(),
            ..on_attempt(1, Phase::Running, "CI fix: the model is working")
        });
        time.pass(4);
        report(Progress {
            pull,
            waiting: Some(Waiting::Github),
            pull_round: Some(PullRound::ci(vec!["e2\u{1b}[1me".into()], true)),
            ..said(
                Phase::PullRequest,
                "pull request #5: waiting for GitHub checks",
            )
        });
        let merged = delivered(true, used(1.0, 10));
        ledger.task_ended("ship", "w1", &merged, TaskEnd::Finished, None);
        ledger.state("ship", &done("w1"));
        let states = [("build", done("w1")), ("ship", done("w1"))];
        ledger.finish(&record("r1", &plan, &states, &[]));

        let file = std::fs::read_to_string(RunLedger::path(dir.path(), "r1")).unwrap();
        assert!(
            !file.contains("\\u001b") && !file.contains("\\u0007"),
            "{file}"
        );
        let saved = RunLedger::load(dir.path(), "r1").unwrap();
        let build = &saved.steps["build"].executions[0];
        assert_eq!(
            (build.model.as_deref(), build.effort.as_deref()),
            (Some("claude[31m-opus-5.5"), Some("high"))
        );
        let checked: Vec<&str> = build.attempts[0]
            .checks
            .iter()
            .map(|check| check.name.as_str())
            .collect();
        assert_eq!(checked, ["lint]0;owned"]);
        let timed: Vec<&str> = build.split.checks.keys().map(String::as_str).collect();
        assert_eq!(timed, ["te[2Jst"]);
        let round = &saved.steps["ship"].executions[0].rounds[0];
        assert_eq!(round.failing_checks, ["e2[1me"]);
    }

    /// Issue #2267: an availability step that waits for its peer to finish its work before it
    /// takes it offline (offline when idle) doesn't wait for an away member: the peer is there,
    /// working. Its ledger counts that time as other, not as member waits, so the run gets no
    /// member_wait flag, whose fix (a fallback squad, a shorter move-after=) such a step, which
    /// changes its own peer, can't take.
    #[test]
    fn an_availability_steps_wait_for_its_peer_to_go_idle_is_not_a_member_wait() {
        let dir = tempfile::tempdir().unwrap();
        let time = Time::new();
        let plan = Plan::parse("rest offline @w1").unwrap();
        let ledger = Ledger::open_with(dir.path(), "r1", None, time.clock());
        ledger.begin(&plan, &RunPauses::default());
        ledger.state("rest", &StepState::Waiting);
        ledger.state("rest", &running("you", None));
        ledger.placed("rest", "you", None);
        let mut report = ledger.watching("rest", |_| {});
        report(Progress {
            waiting: Some(Waiting::Peer),
            ..said(
                Phase::Running,
                "waiting for w1 to finish 2 steps before it goes offline",
            )
        });
        time.pass(20 * 60);
        let rested = Ok(Delivered {
            ok: true,
            output: "w1 is offline".into(),
            ..Delivered::default()
        });
        ledger.task_ended("rest", "you", &rested, TaskEnd::Finished, None);
        ledger.state("rest", &done("you"));
        ledger.finish(&record("r1", &plan, &[("rest", done("you"))], &[]));

        let saved = RunLedger::load(dir.path(), "r1").unwrap();
        assert_adds_up(&saved);
        let rest = &saved.steps["rest"];
        assert_eq!(rest.kind, StepKind::Availability);
        assert_eq!(rest.time["r1"], split(&[(Part::Other, 20 * 60)], &[]));
        assert_eq!(rest.executions[0].split.member_ms, 0);
        let flags = crate::run_bottlenecks::flags(&saved, &Default::default());
        assert!(flags.is_empty(), "{flags:#?}");
    }

    /// Issue #2267: the time the boss's machine sleeps (#243) is kept out of its steps' times,
    /// which the stats' shares and the bottleneck flags read, as the limits it holds its steps
    /// to count only awake time. A ticker tells the ledger every 10 s that the machine is awake.
    /// The first the ledger hears after a sleep, the run's look or the ticker, it keeps the time
    /// since the machine was last seen awake apart, as asleep_ms, in the step and in the
    /// execution and attempt it went to, and their time goes on from then. A step that waited
    /// for a free slot, then for its member, while the machine slept for hours gets no
    /// slot_waits or member_wait flag, nor does its attempt, whose model timed out after 8
    /// minutes of awake time, get a model_time_cap flag.
    #[test]
    fn a_sleep_of_the_bosss_machine_is_kept_out_of_its_steps_times() {
        let dir = tempfile::tempdir().unwrap();
        let time = Time::new();
        // The machine is awake for `secs`, its ticker telling the ledger so every 10 s.
        let ticking = |ledger: &Ledger, secs: u64| {
            for _ in 0..secs / 10 {
                time.pass(10);
                ledger.awake();
            }
        };
        let plan = Plan::parse("build @w1:app Build it").unwrap();
        let ledger = Ledger::open_with(dir.path(), "r1", None, time.clock());
        ledger.awake();
        ledger.begin(&plan, &RunPauses::default());
        ledger.state("build", &StepState::Waiting);
        let folder = Progress {
            waiting: Some(Waiting::Folder),
            ..said(Phase::Queued, "waiting for a free app folder on #devs")
        };
        ledger.state("build", &StepState::WaitingForPeer { progress: folder });
        ticking(&ledger, 60);
        // It sleeps 2 hours, 4 s after its ticker last said it was awake: the clock jumps, and
        // the run's look is the first the ledger hears after.
        time.pass(4 + 2 * 3600);
        ledger.tick();
        ticking(&ledger, 30);
        ledger.state("build", &running("w1", None));
        ledger.placed("build", "w1", Some(1));
        let mut report = ledger.watching("build", |_| {});
        let working = on_attempt(1, Phase::Running, "attempt 1 of 1: the model is working");
        report(working.clone());
        ticking(&ledger, 280);
        // 20 s since its ticker last said so is no sleep: a tick may end late.
        time.pass(20);
        report(said(
            Phase::Reconnecting,
            "lost the connection to w1; waiting up to 600 s for it to come back",
        ));
        ticking(&ledger, 60);
        // It sleeps an hour while the step waits for w1: its ticker is the first to hear after.
        time.pass(3600);
        ledger.awake();
        report(working);
        ticking(&ledger, 120);
        let reason = AttemptEnd::ModelTimedOut;
        report(Observation::AttemptEnded { reason }.progress(1, 1));
        let timed_out = delivered(false, used(1.0, 100));
        ledger.task_ended("build", "w1", &timed_out, TaskEnd::Failed, None);
        let failed = StepState::failed(Some("w1".into()), "its model timed out".into());
        ledger.state("build", &failed);
        ledger.finish(&record("r1", &plan, &[("build", failed)], &[]));

        let saved = RunLedger::load(dir.path(), "r1").unwrap();
        assert_adds_up(&saved);
        let asleep = |mut split: Split, secs: u64| {
            split.asleep_ms = secs * S;
            split
        };
        let build = &saved.steps["build"];
        let parts = [(Part::Slot, 90), (Part::Model, 420), (Part::Member, 60)];
        assert_eq!(
            build.time["r1"],
            asleep(split(&parts, &[]), 4 + 2 * 3600 + 3600)
        );
        let worked = asleep(split(&parts[1..], &[]), 3600);
        let [execution] = build.executions.as_slice() else {
            panic!("{:?}", build.executions);
        };
        assert_eq!(execution.split, worked);
        let [attempt] = execution.attempts.as_slice() else {
            panic!("{:?}", execution.attempts);
        };
        assert_eq!((attempt.end, &attempt.split), (Some(reason), &worked));
        let totals = &saved.totals.time;
        assert_eq!((totals.wall_ms, totals.asleep_ms), (570 * S, 10_804 * S));
        let flags = crate::run_bottlenecks::flags(&saved, &Default::default());
        assert!(flags.is_empty(), "{flags:#?}");
    }

    /// Issue #2267: a ledger of more small values than the most read (250,000), though far under
    /// 16 MB, is never read: reading a value takes memory (an execution written `{}` takes
    /// hundreds of bytes), so a metrics.json of millions of them would exhaust the boss that
    /// opens it. A run whose own ledger, or the ledger of the run it resumes, is one starts a new
    /// one, and the stats skip it with a note. Braces, brackets and commas in its strings, around
    /// an escaped quote, aren't values: a ledger of the most it may hold is read.
    #[test]
    fn a_ledger_of_too_many_small_values_is_never_read_so_it_cant_exhaust_the_boss() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let time = Time::new();
        let plan = Plan::parse("build @w1:app Build it").unwrap();
        // Run `run`'s ledger of `n` executions written `{}`, its issue a string of what would
        // be values outside one: with the object, fields and arrays around them, 2n + 5 values.
        let write = |run: &str, n: usize| {
            let executions = vec!["{}"; n].join(",");
            let text = format!(
                r#"{{"run":"{run}","issue":"{{[,\"{{[,","steps":{{"build":{{"executions":[{executions}]}}}}}}"#
            );
            let path = RunLedger::path(&runs, run);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            std::fs::metadata(path).unwrap().len()
        };
        let most = (MAX_VALUES - 5) / 2;
        write("full", most);
        let full = RunLedger::load(&runs, "full").expect("as many values as a ledger may hold");
        assert_eq!(full.steps["build"].executions.len(), most);
        assert_eq!(full.issue.as_deref(), Some(r#"{[,"{[,"#));
        let size = write("many", most + 1);
        assert!(size < MAX_BYTES / 10, "{size}");
        let many = RunLedger::load(&runs, "many");
        assert!(many.is_none(), "read a ledger of more values than the most");
        let stats = crate::run_stats::gather(&runs, &crate::run_stats::Filter::default());
        let skipped: Vec<(&str, &str)> = stats
            .skipped
            .iter()
            .map(|skipped| (skipped.run.as_str(), skipped.why.as_str()))
            .collect();
        let why = "its ledger holds more than the 250000 values read";
        assert_eq!(skipped, [("many", why)]);
        let read: Vec<&str> = stats.runs.iter().map(|run| run.run.as_str()).collect();
        assert_eq!(read, ["full"]);
        for (run, resumes) in [("many", None), ("next", Some("many"))] {
            write("many", most + 1);
            let ledger = Ledger::open_with(&runs, run, resumes, time.clock());
            ledger.begin(&plan, &RunPauses::default());
            ledger.state("build", &StepState::Waiting);
            let built = delivered(true, used(1.0, 10));
            run_step(
                &ledger,
                &time,
                "build",
                "w1",
                1,
                10,
                built,
                TaskEnd::Finished,
            );
            ledger.state("build", &done("w1"));
            let saved = RunLedger::load(&runs, run).expect("a new ledger");
            assert_eq!((saved.run.as_str(), saved.resumes.as_deref()), (run, None));
            assert_eq!(saved.steps["build"].executions.len(), 1, "{run}");
        }
    }
}
