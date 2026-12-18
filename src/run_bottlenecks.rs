//! Bottleneck flags (#2267): what a plan run's ledger ([`crate::run_ledger`]) shows held the run
//! up, or spent premium requests where a cheaper model would do. Each flag has its evidence
//! (the step, round, member, model, check or wait, its numbers and the threshold they passed)
//! and the plan change that would have helped, in the plan's own terms. `proofkin runs stats`
//! and `GET /api/runs/stats` show each run's flags ([`crate::run_stats`]), and its
//! retrospective gets them as facts ([`crate::retro`]), so the plan lessons learn from them.
//!
//! A run's flags ([`flags`]) come from what its ledger says the run recorded itself, not what a
//! run it resumes did. A check's median comes from earlier runs ([`CheckTimes`]): the median
//! time of the member's last [`MEDIAN_OF`] passing runs of the check, in other runs' ledgers, in
//! the [`MEDIAN_LOOKBACK_MS`] before the run started, and only from [`MEDIAN_NEEDS_RUNS`] of
//! them on. A flag keeps only names, counts and times, and words of its own: never a prompt, an
//! output or what a person said.
//!
//! The flags, in the order a run lists them ([`Found`]):
//!
//! 1. `placed_often`: a step, or its pull request's rounds, placed more than
//!    [`PLACED_MORE_THAN`] times within [`PLACED_WITHIN_MS`] (#2266).
//! 2. `many_cancellations`: at least [`MANY_CANCELLATIONS`] of the run's tasks cancelled by
//!    their step's timeout or a pause.
//! 3. `model_time_cap`: a task whose model ran into the cap on one model run
//!    ([`MODEL_RUN_CAP_MS`]) in an attempt, timing out after at least [`CAPPED_AFTER_MS`], and
//!    went on in another or ran out of attempts.
//! 4. `suite_in_round`: a pull request's round that ran the folder's whole test suite on its
//!    member where the pull request's CI runs the checks (#2246).
//! 5. `member_wait`: a step that waited for its member past its grace, [`MEMBER_GRACE_MS`]
//!    (#2260).
//! 6. `slot_waits`: the run's steps waited at least [`LONG_SLOT_WAIT_MS`] for free slots in
//!    all; it says where adding capacity would help most.
//! 7. `slow_check`: a check that took more than [`SLOW_CHECK_TIMES`] times its median on its
//!    member, and at least [`SLOW_CHECK_MARGIN_MS`] more.
//! 8. `docs_on_costly_model`: a step that changed only documentation on the run's most
//!    expensive model: the one whose tasks report the most premium requests per attempt, more
//!    than [`COSTLY_PER_ATTEMPT`].
//!
//! From where each attempt's model spent its time, as its member timed it (#2470; none from a
//! member too old to time it):
//!
//! 9. `shell_tests`: a step whose models ran tests in their shell for at least
//!    [`SHELL_TESTS_PERCENT`]% of their model time, and at least [`SHELL_TESTS_AT_LEAST_MS`].
//! 10. `loaded_machine`: a member whose machine's processor was at or above
//!     [`BUSY_CPU`]% in at least [`LOADED_PERCENT`]% of the samples taken while the run's models
//!     ran there beside other tasks, of at least [`LOADED_AT_LEAST_SAMPLES`].
//! 11. `rate_limits`: the run's model turns waited on their providers' rate limits for at least
//!     [`RATE_LIMIT_AT_LEAST_MS`] in all.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::Serialize;

use crate::evidence::MAX_ATTEMPTS;
use crate::llm::timing::{BUSY_CPU, LOAD_EVERY, ShellClass};
use crate::retro::{AttemptEnd, RoundKind};
use crate::run_ledger::{
    Attempt, EventKind, Execution, Reason, RunLedger, StepKind, StepLedger, TaskEnd, Timing,
};

const MINUTE_MS: u64 = 60_000;
const DAY_MS: u64 = 24 * 60 * MINUTE_MS;

/// Flag 1 (#2266): a step placed more than this many times within [`PLACED_WITHIN_MS`].
pub const PLACED_MORE_THAN: u64 = 3;
/// Flag 1: the few minutes a step's placements are counted within.
pub const PLACED_WITHIN_MS: u64 = 10 * MINUTE_MS;
/// Flag 2: this many of the run's tasks cancelled by their step's timeout or a pause, or more.
pub const MANY_CANCELLATIONS: u64 = 3;
/// Flag 3: the cap on one model run, an attempt (the runtime's `TASK_TIMEOUT`): a model that
/// runs this long stops, and its task goes on in its next attempt if it has one.
pub const MODEL_RUN_CAP_MS: u64 = millis(crate::llm::copilot::TASK_TIMEOUT);
/// Flag 3: how long an attempt whose model timed out ran, at least, for the cap to be what
/// stopped it: the cap, less a few minutes, as the boss times an attempt from what its member
/// reports. A model that timed out sooner, such as when its provider's request did, or on a
/// provider without the cap, didn't run into it.
pub const CAPPED_AFTER_MS: u64 = MODEL_RUN_CAP_MS - 5 * MINUTE_MS;
/// Flag 5 (#2260): a step's grace for its member while the member is away or reconnecting (the
/// agent's `STEP_TASK_GRACE`): a step that waited longer for its member in all is flagged.
pub const MEMBER_GRACE_MS: u64 = millis(crate::agent::STEP_TASK_GRACE);
/// Flag 6: how long the run's steps waited for free slots, added up, for the waits to be long.
pub const LONG_SLOT_WAIT_MS: u64 = 30 * MINUTE_MS;
/// Flag 7: a check that took more than this many times its median on its member...
pub const SLOW_CHECK_TIMES: u64 = 2;
/// ...and at least this much more than its median.
pub const SLOW_CHECK_MARGIN_MS: u64 = 5 * MINUTE_MS;
/// Flag 7: how many earlier passing runs of a check on a member its median needs.
pub const MEDIAN_NEEDS_RUNS: usize = 3;
/// Flag 7: a median is of the member's last this many passing runs of the check, as a squad's
/// typical check times are.
pub const MEDIAN_OF: usize = crate::check_history::TYPICAL_OF;
/// Flag 7: how far back before a run its checks' medians look, as squads look back.
pub const MEDIAN_LOOKBACK_MS: u64 = crate::check_history::HISTORY_DAYS * DAY_MS;
/// Flag 8: a model whose tasks report more premium requests per attempt than this costs more
/// than a standard model's one.
pub const COSTLY_PER_ATTEMPT: f64 = 1.0;
/// Flag 9 (#2470): a step whose models ran tests in their shell for at least this share of
/// their model time, in percent...
pub const SHELL_TESTS_PERCENT: u64 = 25;
/// ...and for at least this long.
pub const SHELL_TESTS_AT_LEAST_MS: u64 = 5 * MINUTE_MS;
/// Flag 10 (#2470): a member whose machine's processor was at or above [`BUSY_CPU`]% in at
/// least this share of the samples, in percent...
pub const LOADED_PERCENT: u64 = 25;
/// ...of at least this many samples (two minutes, at one every 30 seconds).
pub const LOADED_AT_LEAST_SAMPLES: u64 = 4;
/// Flag 11 (#2470): the run's model turns waited on rate limits at least this long in all.
pub const RATE_LIMIT_AT_LEAST_MS: u64 = 5 * MINUTE_MS;
/// The cheaper model flag 8's fix names when the run used none.
const CHEAPER_MODEL: &str = "claude-sonnet-5.5";
/// The folder's checks that run its whole test suite, by name: its `test` check, and the
/// claims gate's, which runs every test to match the claims (#2246).
pub(crate) const WHOLE_SUITE: [&str; 2] = ["test", crate::pulls::CLAIMS_CHECK];

const fn millis(duration: Duration) -> u64 {
    duration.as_secs() * 1000
}

/// A bottleneck flag: what it found, with its evidence, in words, and the plan change that
/// would have helped.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Flag {
    /// What it found, by its kind (`flag`), with its evidence.
    #[serde(flatten)]
    pub found: Found,
    /// What it found, in words: its numbers and the threshold they passed.
    pub says: String,
    /// The plan change it suggests, in the plan's own terms.
    pub fix: String,
}

/// What a flag found, by kind, and its evidence (see the module's doc). Each field is always
/// there, `null` when it has no value.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "flag", rename_all = "snake_case")]
pub enum Found {
    /// Step `step`, or its pull request's rounds (`rounds`), placed `placements` times within
    /// `within_ms`, on `members` in that order, with `moves` moves and `refusals` refusals
    /// between them: more than `more_than` times within `window_ms`.
    PlacedOften {
        step: String,
        rounds: bool,
        members: Vec<String>,
        placements: u64,
        within_ms: u64,
        moves: u64,
        refusals: u64,
        more_than: u64,
        window_ms: u64,
    },
    /// The run's tasks cancelled `cancellations` times by their step's timeout (`by_timeout`)
    /// or a pause (`by_pause`), of `steps`, the most cancelled first: at least `at_least`.
    ManyCancellations {
        cancellations: u64,
        by_timeout: u64,
        by_pause: u64,
        steps: Vec<String>,
        at_least: u64,
    },
    /// Step `step`'s task on `member` with `model`, whose model ran into the cap on one model
    /// run, `cap_ms`, in its attempts `capped` of the `attempts` it used; it `finished` or not.
    ModelTimeCap {
        step: String,
        member: String,
        model: Option<String>,
        attempts: u64,
        capped: Vec<u32>,
        finished: bool,
        cap_ms: u64,
    },
    /// Step `step`'s round `round`, of kind `round_kind`, on `member` with `model`, which ran
    /// check `check`, the folder's whole test suite, `runs` times for `ms`, where the pull
    /// request's CI runs the checks.
    SuiteInRound {
        step: String,
        round: u32,
        round_kind: Option<RoundKind>,
        member: String,
        model: Option<String>,
        check: String,
        runs: u64,
        ms: u64,
    },
    /// Step `step` waited `waited_ms` for its member (`member`: the one it waited for most,
    /// once it was placed there; none if it waited at the boss): past its grace, `grace_ms`.
    MemberWait {
        step: String,
        member: Option<String>,
        waited_ms: u64,
        grace_ms: u64,
    },
    /// The run's steps waited `waited_ms` for free slots in all, at each of `places`, the
    /// longest first: at least `at_least_ms`.
    SlotWaits {
        waited_ms: u64,
        places: Vec<SlotWait>,
        at_least_ms: u64,
    },
    /// Check `check` of step `step` (in its pull request's round `round`, if it ran in one)
    /// took `ms` on `member` with `model`, and `passed` or not, where its median there is
    /// `median_ms` over its last `earlier_runs` passing runs: more than `times` times it, and
    /// at least `margin_ms` more, from a median of at least `needs_runs` runs.
    SlowCheck {
        step: String,
        round: Option<u32>,
        member: String,
        model: Option<String>,
        check: String,
        passed: bool,
        ms: u64,
        median_ms: u64,
        earlier_runs: u64,
        times: u64,
        margin_ms: u64,
        needs_runs: u64,
    },
    /// Step `step` changed only documentation, `files_changed` files, on `member` with
    /// `model`, its task reporting `premium_requests`, where `model` is the run's most
    /// expensive: `premium_per_attempt` premium requests per attempt, more than `more_than`.
    DocsOnCostlyModel {
        step: String,
        member: String,
        model: String,
        files_changed: u64,
        premium_requests: Option<f64>,
        premium_per_attempt: f64,
        more_than: f64,
    },
    /// Step `step`'s models ran tests in their shell for `test_ms` of their `model_ms` model
    /// time, `share_percent`%, most on `member` with `model`: at least `at_least_percent`%, and
    /// at least `at_least_ms`.
    ShellTests {
        step: String,
        member: String,
        model: Option<String>,
        test_ms: u64,
        model_ms: u64,
        share_percent: u64,
        at_least_percent: u64,
        at_least_ms: u64,
    },
    /// Member `member`'s processor was at or above `busy_cpu`% in `busy_samples` of the
    /// `samples` taken while steps `steps`' models ran there, `share_percent`%, at `cpu_avg`%
    /// on average and `cpu_peak`% at the most, with up to `other_tasks_peak` other tasks
    /// running: at least `at_least_percent`% of at least `at_least_samples`.
    LoadedMachine {
        member: String,
        steps: Vec<String>,
        busy_samples: u64,
        samples: u64,
        share_percent: u64,
        cpu_avg: Option<u32>,
        cpu_peak: Option<u32>,
        other_tasks_peak: u32,
        busy_cpu: u32,
        at_least_percent: u64,
        at_least_samples: u64,
    },
    /// The run's model turns waited `waited_ms` on their providers' rate limits in all, at each
    /// of `waits` (a step on a member), the longest first, and their providers tried again
    /// `retries` times: at least `at_least_ms`.
    RateLimits {
        waited_ms: u64,
        retries: u64,
        waits: Vec<RateLimitWait>,
        at_least_ms: u64,
    },
}

/// How long a step's model turns on a member waited on rate limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RateLimitWait {
    pub step: String,
    pub member: String,
    pub ms: u64,
}

/// Where a run's steps waited for free slots, and how long.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SlotWait {
    /// At this member; none: at the boss, before a member had a free slot.
    pub member: Option<String>,
    pub ms: u64,
}

/// The time of each member's earlier passing runs of each check, read from the ledgers of the
/// runs that ran them, for the medians of flag 7.
#[derive(Debug, Clone, Default)]
pub struct CheckTimes(BTreeMap<(String, String), Vec<CheckTime>>);

/// A passing run of a check: when its placement or round started, in which run, and how long
/// it took.
#[derive(Debug, Clone)]
struct CheckTime {
    at_ms: u64,
    run: String,
    millis: u64,
}

impl CheckTimes {
    /// Adds the passing check runs that `ledger`'s run recorded itself.
    pub fn add(&mut self, ledger: &RunLedger) {
        for step in ledger.steps.values() {
            for execution in own(ledger, step) {
                for (_, at_ms, attempts) in units(execution) {
                    let passed = attempts.iter().flat_map(|a| &a.checks).filter(|c| c.passed);
                    for check in passed {
                        let key = (execution.member.clone(), check.name.clone());
                        self.0.entry(key).or_default().push(CheckTime {
                            at_ms,
                            run: ledger.run.clone(),
                            millis: check.millis,
                        });
                    }
                }
            }
        }
    }

    /// `member`'s median time for check `check` before `before_ms`, in runs other than `run`,
    /// and how many runs it is of: over its last [`MEDIAN_OF`] passing runs in the
    /// [`MEDIAN_LOOKBACK_MS`] before then; none from fewer than [`MEDIAN_NEEDS_RUNS`].
    fn median(&self, member: &str, check: &str, run: &str, before_ms: u64) -> Option<(u64, u64)> {
        let from = before_ms.saturating_sub(MEDIAN_LOOKBACK_MS);
        let key = (member.to_owned(), check.to_owned());
        let mut earlier: Vec<&CheckTime> = self
            .0
            .get(&key)?
            .iter()
            .filter(|time| time.run != run && (from..before_ms).contains(&time.at_ms))
            .collect();
        earlier.sort_by_key(|time| Reverse(time.at_ms));
        earlier.truncate(MEDIAN_OF);
        if earlier.len() < MEDIAN_NEEDS_RUNS {
            return None;
        }
        let mut times: Vec<u64> = earlier.iter().map(|time| time.millis).collect();
        times.sort_unstable();
        let mid = times.len() / 2;
        let median = if times.len().is_multiple_of(2) {
            times[mid - 1].midpoint(times[mid])
        } else {
            times[mid]
        };
        Some((median, earlier.len() as u64))
    }
}

/// The flags of run `id`, from its ledger in `runs_dir` (the boss's runs folder) and, for its
/// checks' medians, the ledgers there written in the [`MEDIAN_LOOKBACK_MS`] before it started.
/// None when it has no ledger that can be read.
pub fn of_run(runs_dir: &Path, id: &str) -> Option<Vec<Flag>> {
    let ledger = crate::run_stats::ledger_of(runs_dir, id)?;
    let from = ledger.started_unix_ms.saturating_sub(MEDIAN_LOOKBACK_MS);
    let times = crate::run_stats::check_times(runs_dir, from);
    Some(flags(&ledger, &times))
}

/// The flags of `ledger`'s run, in the module's order, with the medians of its checks from
/// `times`.
pub fn flags(ledger: &RunLedger, times: &CheckTimes) -> Vec<Flag> {
    let mut flags = placed_often(ledger);
    flags.extend(many_cancellations(ledger));
    flags.extend(model_time_cap(ledger));
    flags.extend(suite_in_round(ledger));
    flags.extend(member_wait(ledger));
    flags.extend(slot_waits(ledger));
    flags.extend(slow_check(ledger, times));
    flags.extend(docs_on_costly_model(ledger));
    flags.extend(shell_tests(ledger));
    flags.extend(loaded_machine(ledger));
    flags.extend(rate_limits(ledger));
    flags
}

/// The executions of `step` that `ledger`'s run placed itself.
fn own<'a>(ledger: &'a RunLedger, step: &'a StepLedger) -> impl Iterator<Item = &'a Execution> {
    step.executions.iter().filter(move |e| e.run == ledger.run)
}

/// `execution`'s attempts, then each of its rounds' with the round's number, each with when it
/// began.
fn units(execution: &Execution) -> impl Iterator<Item = (Option<u32>, u64, &[Attempt])> {
    let rounds = execution.rounds.iter().map(|round| {
        (
            Some(round.n),
            round.started_unix_ms,
            round.attempts.as_slice(),
        )
    });
    std::iter::once((
        None,
        execution.placed_unix_ms,
        execution.attempts.as_slice(),
    ))
    .chain(rounds)
}

/// Flag 1: each step whose placements, or its pull request's rounds', came more than
/// [`PLACED_MORE_THAN`] times within [`PLACED_WITHIN_MS`].
fn placed_often(ledger: &RunLedger) -> Vec<Flag> {
    let mut flags = Vec::new();
    for (id, step) in &ledger.steps {
        // A sign-off isn't placed on a member.
        if step.kind == StepKind::SignOff {
            continue;
        }
        let mut placed: Vec<&Execution> = own(ledger, step).collect();
        placed.sort_by_key(|e| e.placed_unix_ms);
        let window = &placed[busiest(&placed)];
        // The flag's fix pins the step to the member it ended on: its last placement, which may
        // come after the window.
        let (Some(first), Some(last), Some(ended)) = (window.first(), window.last(), placed.last())
        else {
            continue;
        };
        let placements = window.len() as u64;
        if placements <= PLACED_MORE_THAN {
            continue;
        }
        let (from, to) = (first.placed_unix_ms, last.placed_unix_ms);
        // Its pull request was open by then: what moved was its rounds.
        let rounds = step.kind == StepKind::PullRequest
            && placed
                .iter()
                .take_while(|e| e.placed_unix_ms <= to)
                .any(|e| e.pull_request);
        let (mut moves, mut refusals) = (0, 0);
        let between = step
            .events
            .iter()
            .filter(|e| e.run == ledger.run && (from..=to).contains(&e.at_unix_ms));
        for event in between {
            match event.kind {
                EventKind::Moved => moves += 1,
                EventKind::Refused => refusals += 1,
                EventKind::Cancelled | EventKind::Other => {}
            }
        }
        let members: Vec<String> = window.iter().map(|e| e.member.clone()).collect();
        let what = if rounds {
            format!("Step {id}'s pull request rounds were")
        } else {
            format!("Step {id} was")
        };
        let says = format!(
            "{what} placed {placements} times within {}, on {} ({}, {}): more than \
             {PLACED_MORE_THAN} times within {} (#2266).",
            span(to - from),
            and_list(&members),
            count(moves, "move", "moves"),
            count(refusals, "refusal", "refusals"),
            span(PLACED_WITHIN_MS),
        );
        let pin = match step.kind {
            StepKind::PullRequest => format!("pr @{}:<folder>", ended.member),
            _ => format!("@{}:<folder>", ended.member),
        };
        let fix = format!(
            "Keep step {id} on one member: pin it there, `{pin}`, so it waits for a free slot \
             instead of moving; or add a member on another machine to its squad, or raise the \
             machine's task budget (`proofkin agent limits --machine-tasks`)."
        );
        let found = Found::PlacedOften {
            step: id.clone(),
            rounds,
            members,
            placements,
            within_ms: to - from,
            moves,
            refusals,
            more_than: PLACED_MORE_THAN,
            window_ms: PLACED_WITHIN_MS,
        };
        flags.push(Flag { found, says, fix });
    }
    flags
}

/// Where in `placed`, in the order they were placed, the most of them came within
/// [`PLACED_WITHIN_MS`] of the first of them: the earliest of the busiest.
fn busiest(placed: &[&Execution]) -> std::ops::Range<usize> {
    let (mut best, mut end) = (0..0, 0);
    for (start, first) in placed.iter().enumerate() {
        end = end.max(start);
        let since = first.placed_unix_ms;
        while placed
            .get(end)
            .is_some_and(|e| e.placed_unix_ms.saturating_sub(since) <= PLACED_WITHIN_MS)
        {
            end += 1;
        }
        if end - start > best.len() {
            best = start..end;
        }
    }
    best
}

/// Flag 2: the run's tasks cancelled by their step's timeout or a pause, when they are many.
/// Cancelling the run isn't one: it ends the run.
fn many_cancellations(ledger: &RunLedger) -> Option<Flag> {
    let (mut by_timeout, mut by_pause, mut cancellations) = (0u64, 0u64, 0u64);
    let mut by_step: Vec<(&str, u64)> = Vec::new();
    for (id, step) in &ledger.steps {
        let cancelled = step.events.iter().filter(|e| {
            e.run == ledger.run
                && e.kind == EventKind::Cancelled
                && e.reason != Reason::RunCancelled
        });
        let mut of_step = 0;
        for event in cancelled {
            of_step += 1;
            match event.reason {
                Reason::Timeout => by_timeout += 1,
                Reason::Paused => by_pause += 1,
                _ => {}
            }
        }
        if of_step > 0 {
            cancellations += of_step;
            by_step.push((id.as_str(), of_step));
        }
    }
    if cancellations < MANY_CANCELLATIONS {
        return None;
    }
    // The most first; a tie in the steps' order.
    by_step.sort_by_key(|(_, n)| Reverse(*n));
    let steps: Vec<String> = by_step.iter().map(|(id, _)| (*id).to_owned()).collect();
    let each: Vec<String> = by_step.iter().map(|(id, n)| format!("{id} {n}")).collect();
    let says = format!(
        "Its steps' tasks were cancelled {cancellations} times, {by_timeout} by their timeout \
         and {by_pause} by a pause ({}): at least {MANY_CANCELLATIONS}.",
        and_list(&each)
    );
    let fix = match (steps.as_slice(), by_timeout >= by_pause) {
        ([one], true) => format!(
            "Give step {one} a longer `timeout=`, or split it into smaller steps that each \
             finish within it."
        ),
        (many, true) => format!(
            "Give steps {} a longer `timeout=`, or split them into smaller steps that each \
             finish within it.",
            and_list(many)
        ),
        ([one], false) => format!(
            "Hold step {one} before it starts, with a sign-off (`approve`) or a `wait:` line, \
             rather than pausing it while it runs: each pause cancels its task."
        ),
        (many, false) => format!(
            "Hold steps {} before they start, with a sign-off (`approve`) or a `wait:` line, \
             rather than pausing them while they run: each pause cancels a task.",
            and_list(many)
        ),
    };
    let found = Found::ManyCancellations {
        cancellations,
        by_timeout,
        by_pause,
        steps,
        at_least: MANY_CANCELLATIONS,
    };
    Some(Flag { found, says, fix })
}

/// Flag 3: each task of the run whose model ran into the cap on one model run in an attempt,
/// and went on in another or ran out of attempts: an attempt whose model timed out after
/// running at least [`CAPPED_AFTER_MS`]. A pull request's rounds try again their own way, and
/// aren't counted.
fn model_time_cap(ledger: &RunLedger) -> Vec<Flag> {
    let mut flags = Vec::new();
    for (id, step) in &ledger.steps {
        for execution in own(ledger, step) {
            let used = execution.attempts.iter().map(|a| a.n).max().unwrap_or(0);
            let capped: Vec<u32> = execution
                .attempts
                .iter()
                .filter(|a| {
                    a.end == Some(AttemptEnd::ModelTimedOut) && a.split.wall_ms >= CAPPED_AFTER_MS
                })
                .map(|a| a.n)
                .collect();
            let finished = execution.end == Some(TaskEnd::Finished);
            let went_on = capped.iter().any(|n| *n < used);
            let ran_out = capped.last() == Some(&used) && !finished;
            if !went_on && !ran_out {
                continue;
            }
            let member = &execution.member;
            let with = execution
                .model
                .as_ref()
                .map(|model| format!(" ({model})"))
                .unwrap_or_default();
            let numbers: Vec<String> = capped.iter().map(ToString::to_string).collect();
            let attempt = if capped.len() == 1 {
                "attempt"
            } else {
                "attempts"
            };
            let mut says = format!(
                "Step {id}'s model ran into the {} cap on one run in {attempt} {} on \
                 {member}{with}",
                span(MODEL_RUN_CAP_MS),
                and_list(&numbers),
            );
            if went_on {
                says += &format!(", so its task used {used} attempts");
            }
            if ran_out {
                says += if went_on {
                    ", and ran out of them"
                } else {
                    ", its last: its task ran out of attempts"
                };
            }
            says.push('.');
            let within = span(MODEL_RUN_CAP_MS);
            let fix = if used < MAX_ATTEMPTS {
                format!(
                    "Split step {id} into smaller steps whose model each finishes within {within}, \
                     or give it more attempts (`attempts={}`) so it goes on past the cap.",
                    used + 1
                )
            } else {
                format!(
                    "Split step {id} into smaller steps whose model each finishes within {within}: \
                     it used the most attempts a step may have ({MAX_ATTEMPTS})."
                )
            };
            let found = Found::ModelTimeCap {
                step: id.clone(),
                member: member.clone(),
                model: execution.model.clone(),
                attempts: u64::from(used),
                capped,
                finished,
                cap_ms: MODEL_RUN_CAP_MS,
            };
            flags.push(Flag { found, says, fix });
        }
    }
    flags
}

/// Flag 4 (#2246): each pull request round of the run that ran a check of the folder's whole
/// test suite, where the pull request's CI runs the checks: a CI round shows it does, as it was
/// about the checks CI failed.
fn suite_in_round(ledger: &RunLedger) -> Vec<Flag> {
    let mut flags = Vec::new();
    for (id, step) in &ledger.steps {
        for execution in own(ledger, step) {
            let ci_runs_checks = execution
                .rounds
                .iter()
                .any(|r| r.kind == Some(RoundKind::Ci) || !r.failing_checks.is_empty());
            if !ci_runs_checks {
                continue;
            }
            for round in &execution.rounds {
                // Each check of the whole suite it ran: how often, and for how long.
                let mut suites: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
                for check in round.attempts.iter().flat_map(|a| &a.checks) {
                    if WHOLE_SUITE.contains(&check.name.as_str()) {
                        let (runs, ms) = suites.entry(check.name.as_str()).or_default();
                        *runs += 1;
                        *ms = ms.saturating_add(check.millis);
                    }
                }
                // One its member said it ran, without its result (it was stopped).
                for (name, ms) in &round.split.checks {
                    if WHOLE_SUITE.contains(&name.as_str()) && *ms > 0 {
                        let (runs, most) = suites.entry(name.as_str()).or_default();
                        *runs = (*runs).max(1);
                        *most = (*most).max(*ms);
                    }
                }
                for (check, (runs, ms)) in suites {
                    let kind = match round.kind {
                        Some(RoundKind::Ci) => "CI-fix round",
                        Some(RoundKind::Review) => "review round",
                        Some(RoundKind::Conflict) => "conflict round",
                        Some(RoundKind::Update) => "update round",
                        Some(RoundKind::Other) | None => "round",
                    };
                    let says = format!(
                        "Step {id}'s {kind} {} on {} ran check {check}, the folder's whole test \
                         suite, {} for {}, where the pull request's CI runs the checks (#2246).",
                        round.n,
                        execution.member,
                        times_word(runs),
                        span(ms),
                    );
                    let fix = "Run only fmt and clippy, and the tests a round changes, on the \
                               worker, and leave the suite to the pull request's CI: `checks: ci` \
                               in the plan or its folder's plan conventions, and \
                               `verify=fmt,clippy,changed` on the step that makes the branch \
                               (#2246)."
                        .to_owned();
                    let found = Found::SuiteInRound {
                        step: id.clone(),
                        round: round.n,
                        round_kind: round.kind,
                        member: execution.member.clone(),
                        model: execution.model.clone(),
                        check: check.to_owned(),
                        runs,
                        ms,
                    };
                    flags.push(Flag { found, says, fix });
                }
            }
        }
    }
    flags
}

/// Flag 5 (#2260): each step that waited for its member, away, paused or reconnecting, longer
/// than its grace in all.
fn member_wait(ledger: &RunLedger) -> Vec<Flag> {
    let mut flags = Vec::new();
    for (id, step) in &ledger.steps {
        let waited_ms = step.time.get(&ledger.run).map_or(0, |time| time.member_ms);
        if step.kind == StepKind::SignOff || waited_ms <= MEMBER_GRACE_MS {
            continue;
        }
        let member = own(ledger, step)
            .filter(|e| e.split.member_ms > 0)
            .max_by_key(|e| e.split.member_ms)
            .map(|e| e.member.clone());
        let on = member
            .as_ref()
            .map(|member| format!(", {member}"))
            .unwrap_or_default();
        let says = format!(
            "Step {id} waited {} for its member{on}, away, paused or reconnecting: past its {} \
             grace (#2260).",
            span(waited_ms),
            span(MEMBER_GRACE_MS),
        );
        let fix = match step.kind {
            StepKind::PullRequest => format!(
                "Step {id} waits for the member that holds its branch: run the steps whose work \
                 it ships on members that stay connected until its pull request opens."
            ),
            _ => format!(
                "Give step {id} a fallback squad (`or #squad` after who runs it), so it moves when \
                 its member stays away, or a shorter `move-after=` ({} minutes by default), \
                 without `pin=strict`.",
                crate::plan::DEFAULT_MOVE_AFTER
            ),
        };
        let found = Found::MemberWait {
            step: id.clone(),
            member,
            waited_ms,
            grace_ms: MEMBER_GRACE_MS,
        };
        flags.push(Flag { found, says, fix });
    }
    flags
}

/// Flag 6: the run's waits for free slots, when they add up to a long time, and where adding
/// capacity would help most: at the member its steps waited at longest, or at the boss.
fn slot_waits(ledger: &RunLedger) -> Option<Flag> {
    let mut at: BTreeMap<Option<&str>, u64> = BTreeMap::new();
    let mut waited_ms = 0u64;
    for step in ledger.steps.values() {
        let of_step = step.time.get(&ledger.run).map_or(0, |time| time.slot_ms);
        waited_ms = waited_ms.saturating_add(of_step);
        let mut placed = 0u64;
        for execution in own(ledger, step).filter(|e| e.split.slot_ms > 0) {
            let ms = execution.split.slot_ms;
            let member = at.entry(Some(execution.member.as_str())).or_default();
            *member = member.saturating_add(ms);
            placed = placed.saturating_add(ms);
        }
        // Before it was placed: at the boss.
        let at_boss = of_step.saturating_sub(placed);
        if at_boss > 0 {
            let boss = at.entry(None).or_default();
            *boss = boss.saturating_add(at_boss);
        }
    }
    if waited_ms < LONG_SLOT_WAIT_MS {
        return None;
    }
    let mut places: Vec<SlotWait> = at
        .into_iter()
        .map(|(member, ms)| SlotWait {
            member: member.map(str::to_owned),
            ms,
        })
        .collect();
    places.sort_by_key(|place| Reverse(place.ms));
    let said = |place: &SlotWait| match &place.member {
        Some(member) => format!("on {member} ({})", span(place.ms)),
        None => format!("at the boss ({})", span(place.ms)),
    };
    let each: Vec<String> = places.iter().map(said).collect();
    let says = format!(
        "Its steps waited {} in all for free slots or hourly limits, at least {}: {}.",
        span(waited_ms),
        span(LONG_SLOT_WAIT_MS),
        and_list(&each),
    );
    let fix = match places.first().and_then(|place| place.member.as_deref()) {
        Some(member) => format!(
            "Add capacity where the steps waited longest, on {member}: raise its machine's task \
             budget (`proofkin agent limits --machine-tasks`) or its hourly limit for this boss, \
             or add a member on another machine to the squads the steps run on."
        ),
        None => "Add capacity to the squads the steps run on, where they waited at the boss for \
                 a member with a free slot: add a member on another machine, or raise the \
                 members' machine task budgets (`proofkin agent limits --machine-tasks`)."
            .to_owned(),
    };
    let found = Found::SlotWaits {
        waited_ms,
        places,
        at_least_ms: LONG_SLOT_WAIT_MS,
    };
    Some(Flag { found, says, fix })
}

/// Flag 7: each check of each step of the run, on each member, whose slowest run there took
/// more than [`SLOW_CHECK_TIMES`] times the member's median for it, and at least
/// [`SLOW_CHECK_MARGIN_MS`] more.
fn slow_check(ledger: &RunLedger, times: &CheckTimes) -> Vec<Flag> {
    struct Slowest<'a> {
        ms: u64,
        round: Option<u32>,
        passed: bool,
        model: Option<&'a String>,
    }
    let mut slowest: BTreeMap<(&str, &str, &str), Slowest<'_>> = BTreeMap::new();
    for (id, step) in &ledger.steps {
        for execution in own(ledger, step) {
            for (round, _, attempts) in units(execution) {
                for check in attempts.iter().flat_map(|a| &a.checks) {
                    let key = (id.as_str(), execution.member.as_str(), check.name.as_str());
                    if slowest.get(&key).is_some_and(|s| s.ms >= check.millis) {
                        continue;
                    }
                    let run = Slowest {
                        ms: check.millis,
                        round,
                        passed: check.passed,
                        model: execution.model.as_ref(),
                    };
                    slowest.insert(key, run);
                }
            }
        }
    }
    let mut flags = Vec::new();
    for ((id, member, check), run) in slowest {
        let started = ledger.started_unix_ms;
        let Some((median_ms, earlier_runs)) = times.median(member, check, &ledger.run, started)
        else {
            continue;
        };
        let over = run.ms.saturating_sub(median_ms);
        if run.ms <= median_ms.saturating_mul(SLOW_CHECK_TIMES) || over < SLOW_CHECK_MARGIN_MS {
            continue;
        }
        let in_round = run
            .round
            .map(|n| format!("'s pull request round {n}"))
            .unwrap_or_default();
        let says = format!(
            "Check {check} took {} on {member} in step {id}{in_round}, more than {SLOW_CHECK_TIMES} \
             times its median there, {} over its last {earlier_runs} passing runs, and {} more.",
            span(run.ms),
            span(median_ms),
            span(over),
        );
        let fix = format!(
            "Run step {id} where check {check} runs at its usual speed: on another member of its \
             squad (`#squad:<folder>`) than {member}, or leave the check to the pull request's \
             CI (`checks: ci`)."
        );
        let found = Found::SlowCheck {
            step: id.to_owned(),
            round: run.round,
            member: member.to_owned(),
            model: run.model.cloned(),
            check: check.to_owned(),
            passed: run.passed,
            ms: run.ms,
            median_ms,
            earlier_runs,
            times: SLOW_CHECK_TIMES,
            margin_ms: SLOW_CHECK_MARGIN_MS,
            needs_runs: MEDIAN_NEEDS_RUNS as u64,
        };
        flags.push(Flag { found, says, fix });
    }
    flags
}

/// Flag 8: each model step of the run that changed only documentation on the run's most
/// expensive model, when that one costs more than a standard model.
fn docs_on_costly_model(ledger: &RunLedger) -> Vec<Flag> {
    // Each model's premium requests and attempts, as the run's tasks' results report them.
    let mut used: BTreeMap<&str, (f64, u64)> = BTreeMap::new();
    for step in ledger.steps.values() {
        for execution in own(ledger, step) {
            let premium = execution.usage.as_ref().and_then(|u| u.premium_requests);
            let (Some(model), Some(premium)) = (execution.model.as_deref(), premium) else {
                continue;
            };
            let attempts: usize = units(execution).map(|(_, _, a)| a.len()).sum();
            let (all, tries) = used.entry(model).or_default();
            *all += premium;
            *tries += (attempts as u64).max(1);
        }
    }
    let rates: Vec<(&str, f64)> = used
        .into_iter()
        .map(|(model, (premium, attempts))| (model, premium / attempts as f64))
        .collect();
    let Some(most) = rates.iter().map(|(_, rate)| *rate).max_by(f64::total_cmp) else {
        return Vec::new();
    };
    if most <= COSTLY_PER_ATTEMPT {
        return Vec::new();
    }
    let cheaper = rates
        .iter()
        .filter(|(_, rate)| *rate < most)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(model, _)| *model);
    let mut flags = Vec::new();
    for (id, step) in &ledger.steps {
        if step.kind != StepKind::Model {
            continue;
        }
        let docs_only = own(ledger, step).filter(|e| {
            e.docs_only == Some(true)
                && e.files_changed > 0
                && e.model.as_deref().is_some_and(|model| {
                    rates
                        .iter()
                        .any(|(costly, rate)| *costly == model && *rate >= most)
                })
        });
        let Some(execution) = docs_only.last() else {
            continue;
        };
        let model = execution.model.clone().unwrap_or_default();
        let files = count(execution.files_changed, "file", "files");
        let premium_requests = execution.usage.as_ref().and_then(|u| u.premium_requests);
        let says = format!(
            "Step {id} changed only documentation ({files}) on {} with {model}, the run's most \
             expensive model: {} premium requests per attempt, more than {}.",
            execution.member,
            amount(most),
            amount(COSTLY_PER_ATTEMPT),
        );
        let fix = match cheaper.or(Some(CHEAPER_MODEL).filter(|cheap| *cheap != model)) {
            Some(cheap) => format!(
                "Give step {id} a cheaper model, such as `model={cheap}`: documentation doesn't \
                 need {model}."
            ),
            None => format!(
                "Give step {id} a cheaper model (`model=`): documentation doesn't need {model}."
            ),
        };
        let found = Found::DocsOnCostlyModel {
            step: id.clone(),
            member: execution.member.clone(),
            model,
            files_changed: execution.files_changed,
            premium_requests,
            premium_per_attempt: most,
            more_than: COSTLY_PER_ATTEMPT,
        };
        flags.push(Flag { found, says, fix });
    }
    flags
}

/// The timing of each attempt of `execution`'s, and of its rounds', that its member timed.
fn timings(execution: &Execution) -> impl Iterator<Item = &Timing> {
    units(execution)
        .flat_map(|(_, _, attempts)| attempts)
        .filter_map(|attempt| attempt.timing.as_ref())
}

/// Flag 9 (#2470): each step whose models, in the run's own tasks, ran tests in their shell for
/// at least [`SHELL_TESTS_PERCENT`]% of their model time and at least
/// [`SHELL_TESTS_AT_LEAST_MS`], as their members timed it.
fn shell_tests(ledger: &RunLedger) -> Vec<Flag> {
    let mut flags = Vec::new();
    for (id, step) in &ledger.steps {
        let (mut test_ms, mut model_ms) = (0u64, 0u64);
        // The task whose models ran tests the longest.
        let mut most: Option<(&Execution, u64)> = None;
        for execution in own(ledger, step) {
            let mut of_task = 0u64;
            for timing in timings(execution) {
                of_task = of_task.saturating_add(timing.shell_ms(ShellClass::Test));
                model_ms = model_ms.saturating_add(timing.model_ms);
            }
            test_ms = test_ms.saturating_add(of_task);
            if of_task > 0 && most.is_none_or(|(_, ms)| of_task > ms) {
                most = Some((execution, of_task));
            }
        }
        let Some((execution, _)) = most else {
            continue;
        };
        let share = test_ms.saturating_mul(100) / model_ms.max(1);
        if model_ms == 0 || test_ms < SHELL_TESTS_AT_LEAST_MS || share < SHELL_TESTS_PERCENT {
            continue;
        }
        // Tests that ran at once each count whole: more than the model's time says no more.
        let share_percent = share.min(100);
        let member = &execution.member;
        let with = execution
            .model
            .as_ref()
            .map(|model| format!(" ({model})"))
            .unwrap_or_default();
        let says = format!(
            "Step {id}'s models ran tests in their shell for {} of their {} model time \
             ({share_percent}%), most on {member}{with}: at least {SHELL_TESTS_PERCENT}% and {} \
             (#2470).",
            span(test_ms),
            span(model_ms),
            span(SHELL_TESTS_AT_LEAST_MS),
        );
        let fix = format!(
            "Tell step {id}'s model to run only the tests it adds or changes, by name, not the \
             whole suite: in the step's text or the folder's plan conventions. The pull \
             request's CI runs the suite (`checks: ci`)."
        );
        let found = Found::ShellTests {
            step: id.clone(),
            member: member.clone(),
            model: execution.model.clone(),
            test_ms,
            model_ms,
            share_percent,
            at_least_percent: SHELL_TESTS_PERCENT,
            at_least_ms: SHELL_TESTS_AT_LEAST_MS,
        };
        flags.push(Flag { found, says, fix });
    }
    flags
}

/// Flag 10 (#2470): each member whose machine's processor was at or above [`BUSY_CPU`]% in at
/// least [`LOADED_PERCENT`]% of the samples its member took while the run's models ran there
/// beside other tasks, of at least [`LOADED_AT_LEAST_SAMPLES`]. An attempt that ran alone on its
/// machine doesn't count: its own builds and tests kept it busy, and fewer tasks wouldn't help.
fn loaded_machine(ledger: &RunLedger) -> Vec<Flag> {
    #[derive(Default)]
    struct Seen<'a> {
        steps: Vec<&'a str>,
        busy: u64,
        samples: u64,
        // The averages, each weighed by its samples.
        cpu_sum: u64,
        cpu_samples: u64,
        peak: Option<u32>,
        other_tasks_peak: u32,
    }
    let mut at: BTreeMap<&str, Seen<'_>> = BTreeMap::new();
    for (id, step) in &ledger.steps {
        for execution in own(ledger, step) {
            for load in timings(execution).filter_map(|t| t.load.as_ref()) {
                if load.cpu_samples == 0 || load.other_tasks_peak == 0 {
                    continue;
                }
                let samples = u64::from(load.cpu_samples);
                let seen = at.entry(execution.member.as_str()).or_default();
                if !seen.steps.contains(&id.as_str()) {
                    seen.steps.push(id.as_str());
                }
                seen.busy = seen
                    .busy
                    .saturating_add(u64::from(load.cpu_busy).min(samples));
                seen.samples = seen.samples.saturating_add(samples);
                if let Some(avg) = load.cpu_avg {
                    let weighed = u64::from(avg.min(100)).saturating_mul(samples);
                    seen.cpu_sum = seen.cpu_sum.saturating_add(weighed);
                    seen.cpu_samples = seen.cpu_samples.saturating_add(samples);
                }
                seen.peak = seen.peak.max(load.cpu_peak.map(|cpu| cpu.min(100)));
                seen.other_tasks_peak = seen.other_tasks_peak.max(load.other_tasks_peak);
            }
        }
    }
    let mut flags = Vec::new();
    for (member, seen) in at {
        let share_percent = seen.busy.saturating_mul(100) / seen.samples.max(1);
        if seen.samples < LOADED_AT_LEAST_SAMPLES || share_percent < LOADED_PERCENT {
            continue;
        }
        let cpu_avg = seen.cpu_sum.checked_div(seen.cpu_samples);
        let cpu_avg = cpu_avg.map(|avg| u32::try_from(avg).unwrap_or(100));
        let steps: Vec<String> = seen.steps.iter().map(|id| (*id).to_owned()).collect();
        let of_steps = match steps.as_slice() {
            [one] => format!("step {one}"),
            many => format!("steps {}", and_list(many)),
        };
        let mut readings = Vec::new();
        if let Some(avg) = cpu_avg {
            readings.push(format!("{avg}% on average"));
        }
        if let Some(peak) = seen.peak {
            readings.push(format!("{peak}% at the most"));
        }
        if seen.other_tasks_peak > 0 {
            let peak = u64::from(seen.other_tasks_peak);
            let tasks = count(peak, "other task", "other tasks");
            readings.push(format!("up to {tasks} running beside them"));
        }
        let readings = if readings.is_empty() {
            String::new()
        } else {
            format!("; {}", readings.join(", "))
        };
        let says = format!(
            "{member}'s processor was at or above {BUSY_CPU}% in {} of the {} samples taken while \
             the models of {of_steps} ran there ({share_percent}%{readings}): at least \
             {LOADED_PERCENT}% of at least {LOADED_AT_LEAST_SAMPLES}, one every {} (#2470).",
            seen.busy,
            seen.samples,
            span(millis(LOAD_EVERY)),
        );
        let fix = format!(
            "Give {member}'s machine fewer tasks at once (`proofkin agent limits \
             --machine-tasks`), so its models and checks don't compete for its processor, or run \
             {of_steps} on a less loaded member of their squad (`#squad:<folder>`)."
        );
        let found = Found::LoadedMachine {
            member: member.to_owned(),
            steps,
            busy_samples: seen.busy,
            samples: seen.samples,
            share_percent,
            cpu_avg,
            cpu_peak: seen.peak,
            other_tasks_peak: seen.other_tasks_peak,
            busy_cpu: BUSY_CPU,
            at_least_percent: LOADED_PERCENT,
            at_least_samples: LOADED_AT_LEAST_SAMPLES,
        };
        flags.push(Flag { found, says, fix });
    }
    flags
}

/// Flag 11 (#2470): the run's model turns' waits on their providers' rate limits, when they add
/// up to at least [`RATE_LIMIT_AT_LEAST_MS`], and where they waited.
fn rate_limits(ledger: &RunLedger) -> Option<Flag> {
    let mut at: BTreeMap<(&str, &str), u64> = BTreeMap::new();
    let (mut waited_ms, mut retries) = (0u64, 0u64);
    for (id, step) in &ledger.steps {
        for execution in own(ledger, step) {
            for provider in timings(execution).filter_map(|t| t.provider.as_ref()) {
                retries = retries.saturating_add(u64::from(provider.retries));
                let ms = provider.rate_limit_wait_ms;
                if ms == 0 {
                    continue;
                }
                waited_ms = waited_ms.saturating_add(ms);
                let key = (id.as_str(), execution.member.as_str());
                let waited = at.entry(key).or_default();
                *waited = waited.saturating_add(ms);
            }
        }
    }
    if waited_ms < RATE_LIMIT_AT_LEAST_MS {
        return None;
    }
    let mut waits: Vec<RateLimitWait> = at
        .into_iter()
        .map(|((step, member), ms)| RateLimitWait {
            step: step.to_owned(),
            member: member.to_owned(),
            ms,
        })
        .collect();
    waits.sort_by_key(|wait| Reverse(wait.ms));
    let each: Vec<String> = waits
        .iter()
        .map(|w| format!("step {} on {} ({})", w.step, w.member, span(w.ms)))
        .collect();
    let says = format!(
        "Its model turns waited {} in all on their providers' rate limits, at least {}, and \
         their providers tried again {}: {} (#2470).",
        span(waited_ms),
        span(RATE_LIMIT_AT_LEAST_MS),
        times_word(retries),
        and_list(&each),
    );
    let mut steps: Vec<&str> = Vec::new();
    for wait in &waits {
        if !steps.contains(&wait.step.as_str()) {
            steps.push(&wait.step);
        }
    }
    let fix = match steps.as_slice() {
        [one] => format!(
            "Run step {one} after the model steps that ran beside it (`{one} after <step>`), or \
             on a member signed in with another account, so fewer model turns share one \
             account's rate limit."
        ),
        [first, second, ..] => format!(
            "Run steps {} one after another rather than at once (`{second} after {first}`), or \
             on members signed in with other accounts, so fewer model turns share one \
             account's rate limit.",
            and_list(&steps.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()),
        ),
        [] => return None,
    };
    let found = Found::RateLimits {
        waited_ms,
        retries,
        waits,
        at_least_ms: RATE_LIMIT_AT_LEAST_MS,
    };
    Some(Flag { found, says, fix })
}

/// `ms` in words, as the stats say it: a malformed ledger's larger figures say no more than
/// the longest time they say.
fn span(ms: u64) -> String {
    crate::check_history::span(ms.min(crate::run_stats::MAX_SPAN_MS))
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn times_word(n: u64) -> String {
    match n {
        1 => "once".to_owned(),
        n => format!("{n} times"),
    }
}

/// A number of premium requests: to the hundredth, without trailing zeros.
fn amount(n: f64) -> String {
    let text = format!("{n:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_ledger::{CheckRun, Event, Part, Round, Split, Usage, VERSION};

    const MIN: u64 = MINUTE_MS;
    /// When the run started: 2026-12-01 10:00:00 UTC.
    const START: u64 = 1_796_119_200_000;
    const RUN: &str = "20261201-100000-000aa";
    const OPUS: &str = "claude-opus-5.5";

    /// The run's task on `member`, placed `at` minutes after the run started, that ended as
    /// `end`.
    fn task(member: &str, at: u64, end: TaskEnd) -> Execution {
        Execution {
            run: RUN.into(),
            task: Some(at),
            member: member.into(),
            model: Some(OPUS.into()),
            placed_unix_ms: START + at * MIN,
            ended_unix_ms: Some(START + (at + 1) * MIN),
            end: Some(end),
            ..Execution::default()
        }
    }

    /// `execution` as an earlier run's.
    fn earlier(execution: Execution) -> Execution {
        Execution {
            run: "20261130-100000-000zz".into(),
            ..execution
        }
    }

    fn step(kind: StepKind, executions: Vec<Execution>) -> StepLedger {
        StepLedger {
            kind,
            executions,
            ..StepLedger::default()
        }
    }

    /// `step`, its time in the run split into `parts`, in minutes.
    fn timed(mut step: StepLedger, parts: &[(Part, u64)]) -> StepLedger {
        step.time.insert(RUN.into(), split(parts));
        step
    }

    /// A split of `parts`, in minutes.
    fn split(parts: &[(Part, u64)]) -> Split {
        let mut split = Split::default();
        for (part, minutes) in parts {
            let at = match part {
                Part::PlanWaits => &mut split.plan_waits_ms,
                Part::Slot => &mut split.slot_ms,
                Part::Member => &mut split.member_ms,
                Part::Model => &mut split.model_ms,
                Part::Ci => &mut split.ci_ms,
                Part::Checks | Part::Other => &mut split.other_ms,
            };
            *at += minutes * MIN;
            split.wall_ms += minutes * MIN;
        }
        split
    }

    /// The run's ledger, of `steps`.
    fn ledger(steps: Vec<(&str, StepLedger)>) -> RunLedger {
        RunLedger {
            version: VERSION,
            run: RUN.into(),
            started_unix_ms: START,
            updated_unix_ms: START + 240 * MIN,
            steps: steps
                .into_iter()
                .map(|(id, step)| (id.to_owned(), step))
                .collect(),
            ..RunLedger::default()
        }
    }

    /// `ledger`'s flags, with no earlier runs.
    fn flagged(ledger: &RunLedger) -> Vec<Flag> {
        flags(ledger, &CheckTimes::default())
    }

    /// Attempt `n`, ended as `end`, with its checks' results: name, minutes and whether it
    /// passed.
    fn attempt(n: u32, end: AttemptEnd, checks: &[(&str, u64, bool)]) -> Attempt {
        let checks = checks.iter().map(|(name, minutes, passed)| CheckRun {
            name: (*name).into(),
            millis: minutes * MIN,
            passed: *passed,
        });
        Attempt {
            n,
            end: Some(end),
            checks: checks.collect(),
            ..Attempt::default()
        }
    }

    /// Attempt `n`, whose model timed out after `minutes` of its work.
    fn timed_out(n: u32, minutes: u64) -> Attempt {
        Attempt {
            split: split(&[(Part::Model, minutes)]),
            ..attempt(n, AttemptEnd::ModelTimedOut, &[])
        }
    }

    /// A pull request round `n` of `kind`, its CI failing `failing`, with `attempts`.
    fn round(n: u32, kind: RoundKind, failing: &[&str], attempts: Vec<Attempt>) -> Round {
        Round {
            n,
            kind: Some(kind),
            failing_checks: failing.iter().map(|name| (*name).into()).collect(),
            attempts,
            ..Round::default()
        }
    }

    /// What the run's task at `member` met `at` minutes in: `kind`, for `reason`.
    fn event(at: u64, kind: EventKind, member: &str, reason: Reason) -> Event {
        Event {
            run: RUN.into(),
            at_unix_ms: START + at * MIN,
            kind,
            member: member.into(),
            reason,
        }
    }

    /// An earlier run, `days` days before this one, whose task on `member` passed check
    /// `check` in `minutes`.
    fn earlier_run(days: u64, member: &str, check: &str, minutes: u64) -> RunLedger {
        let run = format!("earlier-{days}-{member}-{check}");
        let at = START - days * DAY_MS;
        let mut done = task(member, 0, TaskEnd::Finished);
        done.run.clone_from(&run);
        done.placed_unix_ms = at;
        done.attempts = vec![attempt(1, AttemptEnd::Finished, &[(check, minutes, true)])];
        let steps = BTreeMap::from([("build".to_owned(), step(StepKind::Model, vec![done]))]);
        RunLedger {
            version: VERSION,
            run,
            started_unix_ms: at,
            updated_unix_ms: at + 60 * MIN,
            steps,
            ..RunLedger::default()
        }
    }

    fn premium(n: f64) -> Option<Usage> {
        Some(Usage {
            premium_requests: Some(n),
            ..Usage::default()
        })
    }

    /// Issue #2267, flag 1 (#2266): a step placed more than 3 times within 10 minutes is
    /// flagged, with the members it went to in order and the moves and refusals between them,
    /// and so are a pull request step's rounds once its pull request was open. The fix pins it
    /// to the member it ended on, in the plan's terms: its last placement, though that came
    /// after the busy 10 minutes.
    #[test]
    fn placed_often_flags_a_step_or_its_rounds_placed_more_than_three_times_in_ten_minutes() {
        let mut build = step(
            StepKind::Model,
            vec![
                task("w1", 0, TaskEnd::Moved),
                task("w2", 2, TaskEnd::Moved),
                task("w1", 4, TaskEnd::Refused),
                task("w2", 6, TaskEnd::Moved),
                task("w3", 20, TaskEnd::Finished),
            ],
        );
        build.events = vec![
            event(1, EventKind::Moved, "w1", Reason::Boss),
            event(3, EventKind::Moved, "w2", Reason::Boss),
            event(5, EventKind::Refused, "w1", Reason::HourlyLimit),
            event(7, EventKind::Moved, "w2", Reason::Boss),
        ];
        let mut opened = task("w1", 30, TaskEnd::Moved);
        opened.pull_request = true;
        let ship = step(
            StepKind::PullRequest,
            vec![
                opened,
                task("w2", 50, TaskEnd::Moved),
                task("w3", 53, TaskEnd::Moved),
                task("w2", 56, TaskEnd::Moved),
                task("w3", 59, TaskEnd::Finished),
            ],
        );
        let flags = flagged(&ledger(vec![("build", build), ("ship", ship)]));
        let [build, ship] = flags.as_slice() else {
            panic!("{flags:#?}")
        };
        let members = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
        assert_eq!(
            build.found,
            Found::PlacedOften {
                step: "build".into(),
                rounds: false,
                members: members(&["w1", "w2", "w1", "w2"]),
                placements: 4,
                within_ms: 6 * MIN,
                moves: 2,
                refusals: 1,
                more_than: 3,
                window_ms: 10 * MIN,
            }
        );
        assert_eq!(
            build.says,
            "Step build was placed 4 times within 6 min, on w1, w2, w1 and w2 (2 moves, 1 \
             refusal): more than 3 times within 10 min (#2266)."
        );
        assert_eq!(
            build.fix,
            "Keep step build on one member: pin it there, `@w3:<folder>`, so it waits for a \
             free slot instead of moving; or add a member on another machine to its squad, or \
             raise the machine's task budget (`proofkin agent limits --machine-tasks`)."
        );
        let Found::PlacedOften {
            rounds,
            members,
            placements,
            within_ms,
            ..
        } = &ship.found
        else {
            panic!("{ship:#?}")
        };
        assert!(*rounds);
        assert_eq!((members.join(" "), *placements), ("w2 w3 w2 w3".into(), 4));
        assert_eq!(*within_ms, 9 * MIN);
        assert!(
            ship.says
                .starts_with("Step ship's pull request rounds were placed 4 times within 9 min"),
            "{}",
            ship.says
        );
        assert!(ship.fix.contains("`pr @w3:<folder>`"), "{}", ship.fix);
    }

    /// Issue #2267, flag 1: 3 placements within 10 minutes, or 4 spread over more, aren't
    /// flagged, nor are a sign-off's rounds or an earlier run's placements of a step that the
    /// run resumes.
    #[test]
    fn placed_often_is_not_flagged_for_three_placements_or_more_spread_over_ten_minutes() {
        let three = step(
            StepKind::Model,
            vec![
                task("w1", 0, TaskEnd::Moved),
                task("w2", 1, TaskEnd::Moved),
                task("w1", 2, TaskEnd::Finished),
            ],
        );
        let spread = step(
            StepKind::Model,
            vec![
                task("w1", 0, TaskEnd::Moved),
                task("w2", 4, TaskEnd::Moved),
                task("w1", 8, TaskEnd::Moved),
                task("w2", 19, TaskEnd::Finished),
            ],
        );
        let signed = (0..5).map(|n| task("you", n, TaskEnd::Finished)).collect();
        let mut resumed: Vec<Execution> = (0..4)
            .map(|n| earlier(task("w1", n, TaskEnd::Moved)))
            .collect();
        resumed.push(task("w2", 3, TaskEnd::Finished));
        let steps = vec![
            ("three", three),
            ("spread", spread),
            ("ok", step(StepKind::SignOff, signed)),
            ("resumed", step(StepKind::Model, resumed)),
        ];
        assert_eq!(flagged(&ledger(steps)), []);
    }

    /// Issue #2267, flag 2: 3 of the run's tasks cancelled by their step's timeout or a pause
    /// are many: the flag counts each kind and step, and its fix gives a longer `timeout=`
    /// where timeouts cancelled most, else holds the steps before they start.
    #[test]
    fn many_cancellations_flags_three_tasks_cancelled_by_their_timeout_or_a_pause() {
        let mut build = step(StepKind::Model, Vec::new());
        build.events = vec![
            event(10, EventKind::Cancelled, "w1", Reason::Timeout),
            event(40, EventKind::Cancelled, "w2", Reason::Timeout),
            event(50, EventKind::Moved, "w2", Reason::Boss),
        ];
        let mut test = step(StepKind::Model, Vec::new());
        test.events = vec![
            event(20, EventKind::Cancelled, "w1", Reason::Paused),
            Event {
                run: "20261130-100000-000zz".into(),
                ..event(5, EventKind::Cancelled, "w1", Reason::Timeout)
            },
        ];
        let flags = flagged(&ledger(vec![("build", build), ("test", test)]));
        let [flag] = flags.as_slice() else {
            panic!("{flags:#?}")
        };
        assert_eq!(
            flag.found,
            Found::ManyCancellations {
                cancellations: 3,
                by_timeout: 2,
                by_pause: 1,
                steps: vec!["build".into(), "test".into()],
                at_least: 3,
            }
        );
        assert_eq!(
            flag.says,
            "Its steps' tasks were cancelled 3 times, 2 by their timeout and 1 by a pause \
             (build 2 and test 1): at least 3."
        );
        assert_eq!(
            flag.fix,
            "Give steps build and test a longer `timeout=`, or split them into smaller steps \
             that each finish within it."
        );

        let mut docs = step(StepKind::Model, Vec::new());
        docs.events = (0..3)
            .map(|n| event(n * 10, EventKind::Cancelled, "w1", Reason::Paused))
            .collect();
        let flags = flagged(&ledger(vec![("docs", docs)]));
        assert_eq!(
            flags[0].fix,
            "Hold step docs before it starts, with a sign-off (`approve`) or a `wait:` line, \
             rather than pausing it while it runs: each pause cancels its task."
        );
    }

    /// Issue #2267, flag 2: 2 cancellations aren't many, and the run's own cancellation, which
    /// ends it, cancelling the tasks it ran, isn't one.
    #[test]
    fn many_cancellations_is_not_flagged_for_two_or_for_the_runs_own_cancellation() {
        let mut build = step(StepKind::Model, Vec::new());
        build.events = vec![
            event(10, EventKind::Cancelled, "w1", Reason::Timeout),
            event(20, EventKind::Cancelled, "w1", Reason::Paused),
            event(30, EventKind::Cancelled, "w1", Reason::RunCancelled),
        ];
        let mut test = step(StepKind::Model, Vec::new());
        test.events = vec![
            event(30, EventKind::Cancelled, "w2", Reason::RunCancelled),
            event(30, EventKind::Cancelled, "w3", Reason::RunCancelled),
        ];
        assert_eq!(flagged(&ledger(vec![("build", build), ("test", test)])), []);
    }

    /// Issue #2267, flag 3: a task whose model ran into the hour's cap on one run in an
    /// attempt and went on in another, or ran out of attempts with it, is flagged with its
    /// member, model and the attempts the cap stopped; the fix splits the step or gives it one
    /// more attempt, as far as a step may have.
    #[test]
    fn model_time_cap_flags_a_task_that_went_on_past_its_models_hour_or_ran_out_of_attempts() {
        let mut built = task("w1", 0, TaskEnd::Finished);
        built.attempts = vec![
            timed_out(1, 60),
            attempt(2, AttemptEnd::Finished, &[("fmt", 1, true)]),
        ];
        let mut documented = task("w2", 0, TaskEnd::Failed);
        documented.model = Some("gpt-5.5".into());
        documented.attempts = vec![attempt(1, AttemptEnd::ChecksFailed, &[]), timed_out(2, 60)];
        let mut longest = task("w3", 0, TaskEnd::Finished);
        longest.attempts = (1..=5)
            .map(|n| match n {
                5 => attempt(n, AttemptEnd::Finished, &[]),
                _ => timed_out(n, 60),
            })
            .collect();
        let steps = vec![
            ("build", step(StepKind::Model, vec![built])),
            ("docs", step(StepKind::Model, vec![documented])),
            ("long", step(StepKind::Model, vec![longest])),
        ];
        let flags = flagged(&ledger(steps));
        let [build, docs, long] = flags.as_slice() else {
            panic!("{flags:#?}")
        };
        assert_eq!(
            build.found,
            Found::ModelTimeCap {
                step: "build".into(),
                member: "w1".into(),
                model: Some(OPUS.into()),
                attempts: 2,
                capped: vec![1],
                finished: true,
                cap_ms: 60 * MIN,
            }
        );
        assert_eq!(
            build.says,
            "Step build's model ran into the 1 h cap on one run in attempt 1 on w1 \
             (claude-opus-5.5), so its task used 2 attempts."
        );
        assert_eq!(
            build.fix,
            "Split step build into smaller steps whose model each finishes within 1 h, or give \
             it more attempts (`attempts=3`) so it goes on past the cap."
        );
        assert!(
            matches!(&docs.found, Found::ModelTimeCap { capped, finished: false, .. }
                if *capped == [2])
        );
        assert_eq!(
            docs.says,
            "Step docs's model ran into the 1 h cap on one run in attempt 2 on w2 (gpt-5.5), \
             its last: its task ran out of attempts."
        );
        assert_eq!(
            long.says,
            "Step long's model ran into the 1 h cap on one run in attempts 1, 2, 3 and 4 on w3 \
             (claude-opus-5.5), so its task used 5 attempts."
        );
        assert_eq!(
            long.fix,
            "Split step long into smaller steps whose model each finishes within 1 h: it used \
             the most attempts a step may have (5)."
        );
    }

    /// Issue #2267, flag 3: attempts that ended otherwise (failed checks, a model its provider
    /// stopped) and a model run within the hour aren't flagged, nor is an earlier run's task.
    #[test]
    fn model_time_cap_is_not_flagged_for_attempts_that_ended_otherwise() {
        let mut checked = task("w1", 0, TaskEnd::Finished);
        checked.attempts = vec![
            attempt(1, AttemptEnd::ChecksFailed, &[]),
            attempt(2, AttemptEnd::Finished, &[]),
        ];
        let mut stopped = task("w1", 0, TaskEnd::Finished);
        stopped.attempts = vec![
            attempt(1, AttemptEnd::ModelStopped, &[]),
            attempt(2, AttemptEnd::Finished, &[]),
        ];
        let mut quick = task("w1", 0, TaskEnd::Finished);
        quick.attempts = vec![attempt(1, AttemptEnd::Finished, &[])];
        quick.split = split(&[(Part::Model, 59)]);
        let mut before = earlier(task("w1", 0, TaskEnd::Finished));
        before.attempts = vec![timed_out(1, 60), attempt(2, AttemptEnd::Finished, &[])];
        let steps = vec![
            ("checked", step(StepKind::Model, vec![checked])),
            ("stopped", step(StepKind::Model, vec![stopped])),
            ("quick", step(StepKind::Model, vec![quick])),
            ("resumed", step(StepKind::Model, vec![before])),
        ];
        assert_eq!(flagged(&ledger(steps)), []);
    }

    /// Issue #2267, flag 3: a model that timed out well within the hour, as when its provider's
    /// request timed out, or on a provider without the cap, didn't run into the cap, though its
    /// runtime says its model timed out: its attempt isn't counted. One that timed out after at
    /// least 55 minutes of its attempt is, whatever that time went to.
    #[test]
    fn model_time_cap_is_not_flagged_for_a_model_that_timed_out_well_within_the_hour() {
        let mut request = task("w1", 0, TaskEnd::Finished);
        request.attempts = vec![timed_out(1, 3), attempt(2, AttemptEnd::Finished, &[])];
        let mut nearly = task("w1", 0, TaskEnd::Failed);
        nearly.attempts = vec![attempt(1, AttemptEnd::ChecksFailed, &[]), timed_out(2, 54)];
        // 40 minutes of its model's work, and 15 waiting for its member to reconnect.
        let mut reconnected = timed_out(1, 40);
        reconnected.split = split(&[(Part::Model, 40), (Part::Member, 15)]);
        let mut capped = task("w2", 0, TaskEnd::Finished);
        capped.attempts = vec![reconnected, attempt(2, AttemptEnd::Finished, &[])];
        let steps = vec![
            ("request", step(StepKind::Model, vec![request])),
            ("nearly", step(StepKind::Model, vec![nearly])),
            ("capped", step(StepKind::Model, vec![capped])),
        ];
        let flags = flagged(&ledger(steps));
        let found: Vec<&Found> = flags.iter().map(|flag| &flag.found).collect();
        assert!(
            matches!(found.as_slice(), [Found::ModelTimeCap { step, capped, .. }]
                if step == "capped" && *capped == [1]),
            "{flags:#?}"
        );
    }

    /// Issue #2267, flag 4 (#2246): a pull request's round that ran the folder's whole test
    /// suite (its `test` check, or the claims gate's `claims`) on its member, where a CI round
    /// shows the pull request's CI runs the checks, is flagged with its round, kind, member,
    /// model, check, runs and time; the fix leaves the suite to CI in the plan's terms.
    #[test]
    fn suite_in_round_flags_a_round_that_ran_the_whole_test_check_where_ci_runs_the_checks() {
        let mut shipped = task("w1", 0, TaskEnd::Finished);
        shipped.pull_request = true;
        shipped.rounds = vec![
            round(
                1,
                RoundKind::Ci,
                &["test"],
                vec![
                    attempt(1, AttemptEnd::ChecksFailed, &[("test", 20, false)]),
                    attempt(
                        2,
                        AttemptEnd::Finished,
                        &[("fmt", 1, true), ("test", 22, true)],
                    ),
                ],
            ),
            round(
                2,
                RoundKind::Review,
                &[],
                vec![attempt(
                    1,
                    AttemptEnd::Finished,
                    &[("clippy", 2, true), ("claims", 15, true)],
                )],
            ),
        ];
        let steps = vec![("ship", step(StepKind::PullRequest, vec![shipped]))];
        let flags = flagged(&ledger(steps));
        let [ci, review] = flags.as_slice() else {
            panic!("{flags:#?}")
        };
        assert_eq!(
            ci.found,
            Found::SuiteInRound {
                step: "ship".into(),
                round: 1,
                round_kind: Some(RoundKind::Ci),
                member: "w1".into(),
                model: Some(OPUS.into()),
                check: "test".into(),
                runs: 2,
                ms: 42 * MIN,
            }
        );
        assert_eq!(
            ci.says,
            "Step ship's CI-fix round 1 on w1 ran check test, the folder's whole test suite, 2 \
             times for 42 min, where the pull request's CI runs the checks (#2246)."
        );
        assert_eq!(
            ci.fix,
            "Run only fmt and clippy, and the tests a round changes, on the worker, and leave \
             the suite to the pull request's CI: `checks: ci` in the plan or its folder's plan \
             conventions, and `verify=fmt,clippy,changed` on the step that makes the branch \
             (#2246)."
        );
        assert!(
            matches!(&review.found, Found::SuiteInRound { round: 2, check, runs: 1, ms, .. }
                if check == "claims" && *ms == 15 * MIN)
        );
        assert!(
            review.says.starts_with(
                "Step ship's review round 2 on w1 ran check claims, the folder's whole test \
                 suite, once for 15 min"
            ),
            "{}",
            review.says
        );
    }

    /// Issue #2267, flag 4: a CI fix that ran the failing tests CI named, by name, with fmt
    /// and clippy isn't flagged, nor is a round of a pull request whose CI never failed (no
    /// round shows that its CI runs the checks), nor a step's own checks outside any round.
    #[test]
    fn suite_in_round_is_not_flagged_for_failing_tests_by_name_or_without_a_ci_round() {
        let mut fixed = task("w1", 0, TaskEnd::Finished);
        let checks = [
            ("failing-tests", 3, true),
            ("fmt", 1, true),
            ("clippy", 2, true),
        ];
        let fix = vec![attempt(1, AttemptEnd::Finished, &checks)];
        fixed.rounds = vec![round(1, RoundKind::Ci, &["test"], fix)];
        let mut reviewed = task("w2", 0, TaskEnd::Finished);
        let review = vec![attempt(1, AttemptEnd::Finished, &[("test", 20, true)])];
        reviewed.rounds = vec![round(1, RoundKind::Review, &[], review)];
        let mut built = task("w1", 0, TaskEnd::Finished);
        built.attempts = vec![attempt(1, AttemptEnd::Finished, &[("test", 20, true)])];
        let steps = vec![
            ("ship", step(StepKind::PullRequest, vec![fixed])),
            ("other", step(StepKind::PullRequest, vec![reviewed])),
            ("build", step(StepKind::Model, vec![built])),
        ];
        assert_eq!(flagged(&ledger(steps)), []);
    }

    /// Issue #2267, flag 5 (#2260): a step that waited for its member longer than its grace
    /// (900 s) in the run is flagged with the member it waited for most; the fix gives a model
    /// step a fallback squad or a shorter `move-after=`, and a pull request step, which waits
    /// for the member that holds its branch, members that stay connected.
    #[test]
    fn member_wait_flags_a_step_that_waited_for_its_member_past_its_grace() {
        let mut waited = task("w1", 0, TaskEnd::Finished);
        waited.split = split(&[(Part::Member, 20), (Part::Model, 10)]);
        let build = step(StepKind::Model, vec![waited]);
        let build = timed(build, &[(Part::Member, 20), (Part::Model, 10)]);
        let ship = timed(
            step(StepKind::PullRequest, Vec::new()),
            &[(Part::Member, 16)],
        );
        let flags = flagged(&ledger(vec![("build", build), ("ship", ship)]));
        let [build, ship] = flags.as_slice() else {
            panic!("{flags:#?}")
        };
        assert_eq!(
            build.found,
            Found::MemberWait {
                step: "build".into(),
                member: Some("w1".into()),
                waited_ms: 20 * MIN,
                grace_ms: 15 * MIN,
            }
        );
        assert_eq!(
            build.says,
            "Step build waited 20 min for its member, w1, away, paused or reconnecting: past its \
             15 min grace (#2260)."
        );
        assert_eq!(
            build.fix,
            "Give step build a fallback squad (`or #squad` after who runs it), so it moves when \
             its member stays away, or a shorter `move-after=` (10 minutes by default), without \
             `pin=strict`."
        );
        let at_boss = Found::MemberWait {
            step: "ship".into(),
            member: None,
            waited_ms: 16 * MIN,
            grace_ms: 15 * MIN,
        };
        assert_eq!(ship.found, at_boss);
        assert!(
            ship.fix
                .starts_with("Step ship waits for the member that holds its branch"),
            "{}",
            ship.fix
        );
    }

    /// Issue #2267, flag 5: a step that waited for its member no longer than its grace isn't
    /// flagged, and the time an earlier run's step waited counts in that run only.
    #[test]
    fn member_wait_is_not_flagged_within_the_grace() {
        let build = timed(step(StepKind::Model, Vec::new()), &[(Part::Member, 15)]);
        let mut test = timed(step(StepKind::Model, Vec::new()), &[(Part::Member, 2)]);
        let before = split(&[(Part::Member, 60)]);
        test.time.insert("20261130-100000-000zz".into(), before);
        let steps = vec![("build", build), ("test", test)];
        assert_eq!(flagged(&ledger(steps)), []);
    }

    /// Issue #2267, flag 6: the run's steps waiting 30 minutes or more for free slots in all
    /// is flagged with where they waited, the longest first; the fix adds capacity on the
    /// member where they waited longest, or to the squads when they waited at the boss.
    #[test]
    fn slot_waits_flags_long_waits_for_free_slots_and_where_capacity_would_help_most() {
        let mut on_w1 = task("w1", 0, TaskEnd::Finished);
        on_w1.split = split(&[(Part::Slot, 20), (Part::Model, 10)]);
        let build = timed(step(StepKind::Model, vec![on_w1]), &[(Part::Slot, 25)]);
        let mut on_w2 = task("w2", 0, TaskEnd::Finished);
        on_w2.split = split(&[(Part::Slot, 15)]);
        let test = timed(step(StepKind::Model, vec![on_w2]), &[(Part::Slot, 15)]);
        let flags = flagged(&ledger(vec![("build", build), ("test", test)]));
        let [flag] = flags.as_slice() else {
            panic!("{flags:#?}")
        };
        let at = |member: Option<&str>, minutes: u64| SlotWait {
            member: member.map(str::to_owned),
            ms: minutes * MIN,
        };
        assert_eq!(
            flag.found,
            Found::SlotWaits {
                waited_ms: 40 * MIN,
                places: vec![at(Some("w1"), 20), at(Some("w2"), 15), at(None, 5)],
                at_least_ms: 30 * MIN,
            }
        );
        assert_eq!(
            flag.says,
            "Its steps waited 40 min in all for free slots or hourly limits, at least 30 min: on \
             w1 (20 min), on w2 (15 min) and at the boss (5 min)."
        );
        assert_eq!(
            flag.fix,
            "Add capacity where the steps waited longest, on w1: raise its machine's task budget \
             (`proofkin agent limits --machine-tasks`) or its hourly limit for this boss, or add \
             a member on another machine to the squads the steps run on."
        );

        let queued = timed(step(StepKind::Model, Vec::new()), &[(Part::Slot, 45)]);
        let flags = flagged(&ledger(vec![("build", queued)]));
        assert!(
            flags[0].fix.starts_with(
                "Add capacity to the squads the steps run on, where they waited at the boss"
            ),
            "{}",
            flags[0].fix
        );
    }

    /// Issue #2267, flag 6: waits for free slots under 30 minutes in all aren't flagged, and
    /// the time an earlier run's steps waited counts in that run only.
    #[test]
    fn slot_waits_is_not_flagged_under_half_an_hour() {
        let mut on_w1 = task("w1", 0, TaskEnd::Finished);
        on_w1.split = split(&[(Part::Slot, 20)]);
        let build = timed(step(StepKind::Model, vec![on_w1]), &[(Part::Slot, 20)]);
        let mut test = timed(step(StepKind::Model, Vec::new()), &[(Part::Slot, 9)]);
        let before = split(&[(Part::Slot, 90)]);
        test.time.insert("20261130-100000-000zz".into(), before);
        let steps = vec![("build", build), ("test", test)];
        assert_eq!(flagged(&ledger(steps)), []);
    }

    /// Issue #2267, flag 7: a check that took more than twice its member's median for it, and
    /// at least 5 minutes more, is flagged, in a step or in a pull request's round, with the
    /// median and how many earlier passing runs on that member, in other runs before this one
    /// started, it is of: the last 5. Another member's runs of the check count for that member
    /// only.
    #[test]
    fn slow_check_flags_a_check_over_twice_its_members_median_of_earlier_runs() {
        let mut times = CheckTimes::default();
        for (days, minutes) in [(1, 8), (2, 9), (3, 10), (4, 11), (5, 12), (6, 40)] {
            times.add(&earlier_run(days, "w1", "test", minutes));
            times.add(&earlier_run(days, "w2", "test", 30));
        }
        for days in [1, 2, 3] {
            times.add(&earlier_run(days, "w1", "e2e", 5));
        }
        let mut built = task("w1", 30, TaskEnd::Failed);
        let checks = [("test", 25, false)];
        built.attempts = vec![attempt(1, AttemptEnd::ChecksFailed, &checks)];
        let mut checked = task("w2", 30, TaskEnd::Finished);
        checked.attempts = vec![attempt(1, AttemptEnd::Finished, &[("test", 31, true)])];
        let mut shipped = task("w1", 60, TaskEnd::Finished);
        let fixed = vec![attempt(1, AttemptEnd::Finished, &[("e2e", 16, true)])];
        shipped.rounds = vec![round(1, RoundKind::Review, &[], fixed)];
        let steps = vec![
            ("build", step(StepKind::Model, vec![built])),
            ("check", step(StepKind::Model, vec![checked])),
            ("ship", step(StepKind::PullRequest, vec![shipped])),
        ];
        let flags = flags(&ledger(steps), &times);
        let [build, ship] = flags.as_slice() else {
            panic!("{flags:#?}")
        };
        assert_eq!(
            build.found,
            Found::SlowCheck {
                step: "build".into(),
                round: None,
                member: "w1".into(),
                model: Some(OPUS.into()),
                check: "test".into(),
                passed: false,
                ms: 25 * MIN,
                median_ms: 10 * MIN,
                earlier_runs: 5,
                times: 2,
                margin_ms: 5 * MIN,
                needs_runs: 3,
            }
        );
        assert_eq!(
            build.says,
            "Check test took 25 min on w1 in step build, more than 2 times its median there, 10 \
             min over its last 5 passing runs, and 15 min more."
        );
        assert_eq!(
            build.fix,
            "Run step build where check test runs at its usual speed: on another member of its \
             squad (`#squad:<folder>`) than w1, or leave the check to the pull request's CI \
             (`checks: ci`)."
        );
        assert!(
            matches!(&ship.found, Found::SlowCheck { round: Some(1), check, median_ms,
                earlier_runs: 3, .. } if check == "e2e" && *median_ms == 5 * MIN)
        );
        assert!(
            ship.says
                .contains("on w1 in step ship's pull request round 1,"),
            "{}",
            ship.says
        );
    }

    /// Issue #2267, flag 7: a check within twice its median, or less than 5 minutes over it,
    /// isn't flagged, nor is one without a median: fewer than 3 earlier passing runs on its
    /// member, runs before the 14 days the medians look back, runs after this one started, or
    /// this run's own runs of it.
    #[test]
    fn slow_check_is_not_flagged_near_its_median_or_without_enough_earlier_runs() {
        let mut times = CheckTimes::default();
        for days in [1, 2, 3, 4, 5] {
            times.add(&earlier_run(days, "w1", "test", 10));
        }
        for days in [1, 2, 3] {
            times.add(&earlier_run(days, "w1", "fmt", 2));
            times.add(&earlier_run(days, "w2", "clippy", 5));
            times.add(&earlier_run(days + 15, "w1", "lint", 1));
            // After this run started.
            let mut later = earlier_run(0, "w1", "e2e", 1);
            later.started_unix_ms = START + days * MIN;
            for step in later.steps.values_mut() {
                step.executions[0].placed_unix_ms = START + days * MIN;
            }
            times.add(&later);
        }
        times.add(&earlier_run(1, "w1", "clippy", 5));
        times.add(&earlier_run(2, "w1", "clippy", 5));
        let mut built = task("w1", 0, TaskEnd::Finished);
        let checks = [
            ("test", 19, true),
            ("fmt", 6, true),
            ("clippy", 30, true),
            ("lint", 30, true),
            ("e2e", 30, true),
            ("spell", 1, true),
        ];
        built.attempts = vec![attempt(1, AttemptEnd::Finished, &checks)];
        // The run's own passing runs of spell don't make its median.
        let mut spelled = task("w1", 10, TaskEnd::Finished);
        let spells = [("spell", 1, true), ("spell", 1, true), ("spell", 20, true)];
        spelled.attempts = vec![attempt(1, AttemptEnd::Finished, &spells)];
        let steps = vec![
            ("build", step(StepKind::Model, vec![built])),
            ("docs", step(StepKind::Model, vec![spelled])),
        ];
        let own = ledger(steps);
        times.add(&own);
        assert_eq!(flags(&own, &times), []);
    }

    /// Issue #2267, flag 8: a model step that changed only documentation on the run's most
    /// expensive model (the most premium requests per attempt its tasks report, here 3, more
    /// than 1) is flagged with its member, model, files and premium requests; the fix names
    /// the run's cheaper model, else `claude-sonnet-5.5`.
    #[test]
    fn docs_on_costly_model_flags_a_docs_only_step_on_the_runs_most_expensive_model() {
        let mut built = task("w1", 0, TaskEnd::Finished);
        built.attempts = vec![
            attempt(1, AttemptEnd::ChecksFailed, &[]),
            attempt(2, AttemptEnd::Finished, &[]),
        ];
        built.usage = premium(6.0);
        (built.files_changed, built.docs_only) = (4, Some(false));
        let mut documented = task("w2", 10, TaskEnd::Finished);
        documented.attempts = vec![attempt(1, AttemptEnd::Finished, &[])];
        documented.usage = premium(3.0);
        (documented.files_changed, documented.docs_only) = (2, Some(true));
        let mut reviewed = task("w1", 20, TaskEnd::Finished);
        reviewed.model = Some("gpt-5.5".into());
        reviewed.attempts = vec![attempt(1, AttemptEnd::Finished, &[])];
        reviewed.usage = premium(1.0);
        let steps = vec![
            ("build", step(StepKind::Model, vec![built])),
            ("docs", step(StepKind::Model, vec![documented.clone()])),
            ("review", step(StepKind::Model, vec![reviewed])),
        ];
        let flags = flagged(&ledger(steps));
        let [flag] = flags.as_slice() else {
            panic!("{flags:#?}")
        };
        assert_eq!(
            flag.found,
            Found::DocsOnCostlyModel {
                step: "docs".into(),
                member: "w2".into(),
                model: OPUS.into(),
                files_changed: 2,
                premium_requests: Some(3.0),
                premium_per_attempt: 3.0,
                more_than: 1.0,
            }
        );
        assert_eq!(
            flag.says,
            "Step docs changed only documentation (2 files) on w2 with claude-opus-5.5, the run's \
             most expensive model: 3 premium requests per attempt, more than 1."
        );
        assert_eq!(
            flag.fix,
            "Give step docs a cheaper model, such as `model=gpt-5.5`: documentation doesn't need \
             claude-opus-5.5."
        );

        let alone = vec![("docs", step(StepKind::Model, vec![documented]))];
        let flags = flagged(&ledger(alone));
        assert_eq!(
            flags[0].fix,
            "Give step docs a cheaper model, such as `model=claude-sonnet-5.5`: documentation \
             doesn't need claude-opus-5.5."
        );
    }

    /// Issue #2267, flag 8: a docs-only step on a cheaper model than the run's most expensive,
    /// a step on that model that changed code, a run whose most expensive model costs a
    /// standard model's 1 premium request per attempt, and a run whose tasks reported no
    /// premium requests aren't flagged.
    #[test]
    fn docs_on_costly_model_is_not_flagged_for_code_a_cheaper_model_or_a_standard_rate() {
        let docs_only = |member: &str, model: &str, used: Option<f64>| {
            let mut done = task(member, 0, TaskEnd::Finished);
            done.model = Some(model.into());
            done.attempts = vec![attempt(1, AttemptEnd::Finished, &[])];
            done.usage = used.and_then(premium);
            (done.files_changed, done.docs_only) = (1, Some(true));
            done
        };
        let mut coded = docs_only("w1", OPUS, Some(3.0));
        coded.docs_only = Some(false);
        let cheaper = vec![
            ("build", step(StepKind::Model, vec![coded])),
            (
                "docs",
                step(StepKind::Model, vec![docs_only("w2", "gpt-5.5", Some(1.0))]),
            ),
        ];
        let standard = vec![(
            "docs",
            step(StepKind::Model, vec![docs_only("w2", "gpt-5.5", Some(1.0))]),
        )];
        let unreported = vec![(
            "docs",
            step(StepKind::Model, vec![docs_only("w2", OPUS, None)]),
        )];
        for steps in [cheaper, standard, unreported] {
            assert_eq!(flagged(&ledger(steps)), []);
        }
    }

    /// Issue #2267: a malformed ledger's figures, however large (here times of u64::MAX
    /// milliseconds), are flagged as any others are and said in words, as the longest time the
    /// stats say, without overflowing, so such a ledger fails neither the stats nor the
    /// retrospective that read its flags.
    #[test]
    fn a_malformed_ledgers_largest_figures_are_flagged_without_overflowing() {
        let most = u64::MAX;
        let mut times = CheckTimes::default();
        for days in [1, 2, 3] {
            times.add(&earlier_run(days, "w1", "test", 10));
        }
        let waited = Split {
            wall_ms: most,
            slot_ms: most,
            member_ms: most,
            ..Split::default()
        };
        let mut done = task("w1", 0, TaskEnd::Finished);
        done.split = waited.clone();
        let mut checked = attempt(1, AttemptEnd::Finished, &[]);
        checked.checks = vec![CheckRun {
            name: "test".into(),
            millis: most,
            passed: true,
        }];
        done.attempts = vec![checked];
        let mut build = step(StepKind::Model, vec![done]);
        build.time.insert(RUN.into(), waited);
        let flags = flags(&ledger(vec![("build", build)]), &times);
        let kinds: Vec<String> = flags
            .iter()
            .map(|flag| serde_json::to_value(flag).unwrap()["flag"].to_string())
            .collect();
        assert_eq!(
            kinds,
            [r#""member_wait""#, r#""slot_waits""#, r#""slow_check""#]
        );
        let longest = crate::check_history::span(crate::run_stats::MAX_SPAN_MS);
        for flag in &flags {
            assert!(flag.says.contains(&longest), "{longest}: {}", flag.says);
        }
    }

    /// Attempt `n`, finished, as its member timed it.
    fn timed_attempt(n: u32, timing: Timing) -> Attempt {
        Attempt {
            timing: Some(timing),
            ..attempt(n, AttemptEnd::Finished, &[])
        }
    }

    /// A timing whose model ran `model` minutes, its shell running tests for `tests` minutes
    /// and builds for `builds`.
    fn shell_time(model: u64, tests: u64, builds: u64) -> Timing {
        use crate::llm::timing::{ToolKind, Total};
        let total = |calls, minutes: u64| Total {
            calls,
            ms: minutes * MIN,
        };
        Timing {
            model_ms: model * MIN,
            kinds: BTreeMap::from([(ToolKind::Shell, total(4, tests + builds))]),
            shell: BTreeMap::from([
                (ShellClass::Test, total(2, tests)),
                (ShellClass::Build, total(2, builds)),
            ]),
            ..Timing::default()
        }
    }

    /// Issue #2470, flag 9: a step whose models ran tests in their shell for at least 25% of
    /// their model time, and at least 5 minutes, over its tasks' attempts, is flagged with the
    /// member and model of the task whose models ran tests the longest, not its first task, and
    /// its numbers, and its fix tells the step's model to run only the tests it adds or
    /// changes, by name. A step under 25%, one whose tests took under 5 minutes, and one whose
    /// member timed nothing aren't.
    #[test]
    fn shell_tests_flags_a_step_whose_models_ran_tests_for_much_of_their_time() {
        // The step's first task, on w4 with another model: 4 of its 16 minutes.
        let mut first = task("w4", 0, TaskEnd::Failed);
        first.model = Some(CHEAPER_MODEL.into());
        first.attempts = vec![timed_attempt(1, shell_time(16, 4, 0))];
        let mut built = task("w1", 2, TaskEnd::Finished);
        // 10 of its 40 minutes, the longest. The 10 minutes of builds don't count.
        built.attempts = vec![
            timed_attempt(1, shell_time(30, 6, 10)),
            timed_attempt(2, shell_time(10, 4, 0)),
        ];
        let mut long = task("w2", 0, TaskEnd::Finished);
        long.attempts = vec![timed_attempt(1, shell_time(60, 14, 0))];
        let mut quick = task("w2", 0, TaskEnd::Finished);
        quick.attempts = vec![timed_attempt(1, shell_time(10, 4, 0))];
        let mut untimed = task("w3", 0, TaskEnd::Finished);
        untimed.attempts = vec![attempt(1, AttemptEnd::Finished, &[("test", 30, true)])];
        let steps = vec![
            ("build", step(StepKind::Model, vec![first, built])),
            ("long", step(StepKind::Model, vec![long])),
            ("quick", step(StepKind::Model, vec![quick])),
            ("untimed", step(StepKind::Model, vec![untimed])),
        ];
        let flags = flagged(&ledger(steps));
        let [flag] = flags.as_slice() else {
            panic!("{flags:#?}");
        };
        // 14 of the step's 56 minutes: 25%.
        assert_eq!(
            flag.found,
            Found::ShellTests {
                step: "build".into(),
                member: "w1".into(),
                model: Some(OPUS.into()),
                test_ms: 14 * MIN,
                model_ms: 56 * MIN,
                share_percent: 25,
                at_least_percent: 25,
                at_least_ms: 5 * MIN,
            }
        );
        assert_eq!(serde_json::to_value(flag).unwrap()["flag"], "shell_tests");
        assert_eq!(
            flag.says,
            "Step build's models ran tests in their shell for 14 min of their 56 min model time \
             (25%), most on w1 (claude-opus-5.5): at least 25% and 5 min (#2470)."
        );
        assert_eq!(
            flag.fix,
            "Tell step build's model to run only the tests it adds or changes, by name, not the \
             whole suite: in the step's text or the folder's plan conventions. The pull \
             request's CI runs the suite (`checks: ci`)."
        );
    }

    /// A timing whose machine was sampled `samples` times, `busy` of them at or above 90% CPU,
    /// at `avg`% on average and `peak`% at the most, with up to `others` other tasks.
    fn loaded(samples: u32, busy: u32, avg: u32, peak: u32, others: u32) -> Timing {
        use crate::llm::timing::Load;
        Timing {
            model_ms: u64::from(samples) * MIN / 2,
            load: Some(Load {
                samples,
                cpu_avg: Some(avg),
                cpu_peak: Some(peak),
                cpu_busy: busy,
                cpu_samples: samples,
                other_tasks_peak: others,
                ..Load::default()
            }),
            ..Timing::default()
        }
    }

    /// Issue #2470, flag 10: a member whose machine's processor was at or above 90% in at least
    /// 25% of the samples taken while the run's models ran there, of at least 4, is flagged
    /// with the steps that ran there and its readings, and its fix lowers that machine's task
    /// budget or moves the steps to a less loaded member. A member busy in under 25% of its
    /// samples, one with too few samples to say, and one whose models ran with no other task
    /// beside them, busy with their own builds and tests, aren't.
    #[test]
    fn loaded_machine_flags_a_member_whose_processor_was_busy_for_much_of_the_time() {
        let on = |member: &str, timing: Timing| {
            let mut done = task(member, 0, TaskEnd::Finished);
            done.attempts = vec![timed_attempt(1, timing)];
            done
        };
        let build = step(
            StepKind::Model,
            vec![
                on("w1", loaded(10, 3, 80, 99, 2)),
                on("w2", loaded(20, 4, 60, 95, 0)),
                on("w4", loaded(24, 6, 70, 100, 0)),
            ],
        );
        let test = step(
            StepKind::Model,
            vec![
                on("w1", loaded(6, 5, 95, 100, 1)),
                on("w3", loaded(3, 3, 99, 100, 0)),
            ],
        );
        let flags = flagged(&ledger(vec![("build", build), ("test", test)]));
        let [flag] = flags.as_slice() else {
            panic!("{flags:#?}");
        };
        assert_eq!(
            flag.found,
            Found::LoadedMachine {
                member: "w1".into(),
                steps: vec!["build".into(), "test".into()],
                busy_samples: 8,
                samples: 16,
                share_percent: 50,
                // (80 × 10 + 95 × 6) / 16, rounded down.
                cpu_avg: Some(85),
                cpu_peak: Some(100),
                other_tasks_peak: 2,
                busy_cpu: 90,
                at_least_percent: 25,
                at_least_samples: 4,
            }
        );
        assert_eq!(
            serde_json::to_value(flag).unwrap()["flag"],
            "loaded_machine"
        );
        assert_eq!(
            flag.says,
            "w1's processor was at or above 90% in 8 of the 16 samples taken while the models of \
             steps build and test ran there (50%; 85% on average, 100% at the most, up to 2 \
             other tasks running beside them): at least 25% of at least 4, one every 30 s \
             (#2470)."
        );
        assert_eq!(
            flag.fix,
            "Give w1's machine fewer tasks at once (`proofkin agent limits --machine-tasks`), so \
             its models and checks don't compete for its processor, or run steps build and test \
             on a less loaded member of their squad (`#squad:<folder>`)."
        );
    }

    /// A timing whose model turns waited `minutes` on rate limits, its provider trying again
    /// `retries` times.
    fn rate_limited(minutes: u64, retries: u32) -> Timing {
        use crate::llm::timing::ProviderTime;
        Timing {
            model_ms: 30 * MIN,
            provider: Some(ProviderTime {
                turns: 10,
                ms: 20 * MIN,
                retries,
                rate_limit_wait_ms: minutes * MIN,
                ..ProviderTime::default()
            }),
            ..Timing::default()
        }
    }

    /// Issue #2470, flag 11: the run's model turns' waits on rate limits, when they add up to
    /// at least 5 minutes, are flagged with each step and member that waited, the longest
    /// first, and the providers' retries; its fix runs the steps one after another or on
    /// members with other accounts. Waits under 5 minutes in all aren't flagged.
    #[test]
    fn rate_limits_flags_the_runs_waits_on_its_providers_rate_limits() {
        let on = |member: &str, timing: Timing| {
            let mut done = task(member, 0, TaskEnd::Finished);
            done.attempts = vec![timed_attempt(1, timing)];
            done
        };
        let steps = |build: u64, test: u64| {
            vec![
                (
                    "build",
                    step(StepKind::Model, vec![on("w1", rate_limited(build, 2))]),
                ),
                (
                    "test",
                    step(StepKind::Model, vec![on("w2", rate_limited(test, 1))]),
                ),
                (
                    "docs",
                    step(StepKind::Model, vec![on("w2", rate_limited(0, 0))]),
                ),
            ]
        };
        let flags = flagged(&ledger(steps(2, 4)));
        let [flag] = flags.as_slice() else {
            panic!("{flags:#?}");
        };
        let wait = |step: &str, member: &str, minutes: u64| RateLimitWait {
            step: step.into(),
            member: member.into(),
            ms: minutes * MIN,
        };
        assert_eq!(
            flag.found,
            Found::RateLimits {
                waited_ms: 6 * MIN,
                retries: 3,
                waits: vec![wait("test", "w2", 4), wait("build", "w1", 2)],
                at_least_ms: 5 * MIN,
            }
        );
        assert_eq!(serde_json::to_value(flag).unwrap()["flag"], "rate_limits");
        assert_eq!(
            flag.says,
            "Its model turns waited 6 min in all on their providers' rate limits, at least 5 \
             min, and their providers tried again 3 times: step test on w2 (4 min) and step \
             build on w1 (2 min) (#2470)."
        );
        assert_eq!(
            flag.fix,
            "Run steps test and build one after another rather than at once (`build after \
             test`), or on members signed in with other accounts, so fewer model turns share \
             one account's rate limit."
        );

        assert_eq!(flagged(&ledger(steps(2, 2))), []);
    }
}
