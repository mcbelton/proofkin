//! What a model attempt spent its time on (#2470), for the run ledger (#2267): each tool call's
//! kind and duration, a shell command's class by its first words, the provider's time per model
//! turn, the machine's load while the attempt ran, and its checks' build and run times.
//!
//! Only kinds, durations, counts and load numbers are kept: never a command's arguments or
//! output, a file's path or anything a tool returned. A caller that must name the MCP tools its
//! run called asks for them apart (see [`super::mcp_calls`]); an attempt's timing never has them.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::mcp_calls::McpCalls;
use crate::evidence::CheckResult;

/// The most tool calls and model turns an attempt lists one by one; its totals count them all.
pub const MAX_LISTED: usize = 500;

/// How often the machine's load is sampled while a model runs.
pub const LOAD_EVERY: Duration = Duration::from_secs(30);

/// The processor use from which a load sample counts as busy, in percent.
pub const BUSY_CPU: u32 = 90;

/// The longest a single call, turn or wait may say it took: longer is a bad reading.
pub const LONGEST_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// What kind of tool a model called.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// A shell command, or reading, writing or stopping one that runs on.
    Shell,
    /// Reading or searching files.
    Read,
    /// Creating or changing files.
    Edit,
    /// A tool of an MCP server.
    Mcp,
    /// Anything else, or a kind a newer worker names.
    #[default]
    #[serde(other)]
    Other,
}

/// What a shell command does, by its first words only (see [`shell_class`]).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ShellClass {
    Build,
    Test,
    Git,
    #[default]
    #[serde(other)]
    Other,
}

/// One tool call: its kind, a shell command's class, and how long it took.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    #[serde(default)]
    pub kind: ToolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<ShellClass>,
    #[serde(default)]
    pub ms: u64,
}

/// Calls of one kind or class, added up. Calls that ran at the same time each count whole.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Total {
    pub calls: u32,
    pub ms: u64,
}

/// One model call, as the provider reported it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelTurn {
    /// From the request to the first token, where the provider says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
    /// The whole call; for Claude and Codex, the time between tool calls.
    pub ms: u64,
    /// The provider's failed tries before this call answered.
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub retries: u32,
    /// The time it waited on rate limits before this call.
    #[serde(skip_serializing_if = "is_zero")]
    pub rate_limit_wait_ms: u64,
}

/// The model turns of an attempt, added up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderTime {
    pub turns: u32,
    pub ms: u64,
    /// Time to the first token, added up over the turns that report it.
    #[serde(skip_serializing_if = "is_zero")]
    pub first_token_ms: u64,
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub retries: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub rate_limit_wait_ms: u64,
}

/// One reading of the machine's load (see [`crate::check_slots::Machine::load_now`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoadSample {
    /// Processor use over the last minute, in percent.
    pub cpu_percent: Option<u32>,
    /// Available memory, in bytes.
    pub memory_available: Option<u64>,
    /// The tasks running on the machine besides this one.
    pub other_tasks: Option<u32>,
}

/// The machine's load while an attempt's model ran, sampled every [`LOAD_EVERY`]. Each average
/// is over the samples that had its reading.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Load {
    pub samples: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_avg: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_peak: Option<u32>,
    /// The samples at or above [`BUSY_CPU`] percent, of `cpu_samples`.
    pub cpu_busy: u32,
    pub cpu_samples: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_available_avg: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_available_min: Option<u64>,
    /// The other tasks running, added up over `task_samples` (their average is the one divided
    /// by the other), and the most at once.
    pub other_tasks_sum: u32,
    pub other_tasks_peak: u32,
    pub task_samples: u32,
}

/// A check's time, with its build apart from its run where the runner says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckTime {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_ms: Option<u64>,
}

impl CheckTime {
    pub fn of(result: &CheckResult) -> Self {
        let split = check_split(&result.output, result.millis);
        Self {
            name: result.name.clone(),
            ms: result.millis,
            build_ms: split.map(|(build, _)| build),
            run_ms: split.map(|(_, run)| run),
        }
    }
}

/// Where one attempt's time went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AttemptTiming {
    pub attempt: u32,
    /// The time its model ran, from its start to its answer or its stop.
    pub model_ms: u64,
    /// Its tool calls in the order they ended, the first [`MAX_LISTED`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<ToolCall>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub kinds: BTreeMap<ToolKind, Total>,
    /// Its shell commands' time by class.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub shell: BTreeMap<ShellClass, Total>,
    /// Its model turns, the first [`MAX_LISTED`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<ModelTurn>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load: Option<Load>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckTime>,
}

impl AttemptTiming {
    /// The timing as a peer sent it, within bounds: lists cut to [`MAX_LISTED`], check names to
    /// 100 characters on one line, and durations to [`LONGEST_MS`].
    pub fn checked(mut self) -> Self {
        self.model_ms = self.model_ms.min(LONGEST_MS);
        self.calls.truncate(MAX_LISTED);
        for call in &mut self.calls {
            call.ms = call.ms.min(LONGEST_MS);
        }
        self.turns.truncate(MAX_LISTED);
        for turn in &mut self.turns {
            turn.ms = turn.ms.min(LONGEST_MS);
            turn.first_token_ms = turn.first_token_ms.map(|ms| ms.min(LONGEST_MS));
            turn.rate_limit_wait_ms = turn.rate_limit_wait_ms.min(LONGEST_MS);
        }
        self.checks.truncate(MAX_LISTED);
        for check in &mut self.checks {
            check.name = crate::runs::one_line(&check.name)
                .chars()
                .take(100)
                .collect();
        }
        self
    }
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis())
        .unwrap_or(u64::MAX)
        .min(LONGEST_MS)
}

/// The class of shell command `command`, from its first words only: the program, past a `cd`,
/// variable settings or a shell it is wrapped in, and the word or two after it.
pub fn shell_class(command: &str) -> ShellClass {
    class_in(command, 0)
}

fn class_in(command: &str, depth: usize) -> ShellClass {
    for segment in command.split(['\n', ';', '&', '|']) {
        let words: Vec<String> = segment
            .split_whitespace()
            .map(|word| {
                word.trim_matches(|c| matches!(c, '"' | '\'' | '`' | '(' | ')' | '{' | '}'))
            })
            .filter(|word| !word.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        let mut words = words.iter().map(String::as_str).skip_while(|word| {
            (word.contains('=') && !word.starts_with('-')) || matches!(*word, "time" | "env")
        });
        let Some(program) = words.next().map(program_name) else {
            continue;
        };
        if matches!(
            program,
            "cd" | "pushd" | "popd" | "set-location" | "sl" | "chdir"
        ) {
            continue;
        }
        let rest: Vec<&str> = words.collect();
        // A shell it is wrapped in: what it runs is the command.
        if matches!(
            program,
            "bash" | "sh" | "zsh" | "pwsh" | "powershell" | "cmd" | "wsl"
        ) {
            let Some(at) = rest
                .iter()
                .position(|w| matches!(*w, "-c" | "-lc" | "-command" | "/c" | "/k" | "--"))
            else {
                return ShellClass::Other;
            };
            if depth >= 2 {
                return ShellClass::Other;
            }
            return class_in(&rest[at + 1..].join(" "), depth + 1);
        }
        return program_class(program, &rest);
    }
    ShellClass::Other
}

/// `word` as a program's name: without its folder or a Windows extension.
fn program_name(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    [".exe", ".cmd", ".bat", ".ps1"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .unwrap_or(name)
}

fn program_class(program: &str, rest: &[&str]) -> ShellClass {
    use ShellClass::{Build, Git, Other, Test};
    // The first word after the program that isn't an option.
    let sub = rest
        .iter()
        .copied()
        .find(|w| !w.starts_with('-') && !w.starts_with('+'))
        .unwrap_or("");
    let named = |word: &str| {
        if word.contains("test") {
            Test
        } else if word.contains("build") || word.contains("compile") {
            Build
        } else {
            Other
        }
    };
    match program {
        "git" | "gh" => Git,
        "cargo" => match sub {
            "test" | "t" | "nextest" | "bench" | "miri" => Test,
            "build" | "b" | "check" | "c" | "clippy" | "doc" | "d" | "rustc" => Build,
            _ => Other,
        },
        "npm" | "pnpm" | "yarn" | "bun" => match sub {
            "test" | "t" => Test,
            "build" => Build,
            "run" | "run-script" => {
                let script = rest
                    .iter()
                    .copied()
                    .skip_while(|w| !matches!(*w, "run" | "run-script"))
                    .nth(1)
                    .unwrap_or("");
                named(script)
            }
            _ => Other,
        },
        "node" | "deno" => {
            if rest.contains(&"--test") || sub == "test" {
                Test
            } else {
                Other
            }
        }
        "npx" | "pnpx" | "bunx" => match sub {
            "jest" | "vitest" | "mocha" | "playwright" | "ava" | "tap" => Test,
            "tsc" | "webpack" | "vite" | "esbuild" | "rollup" => Build,
            other => named(other),
        },
        "go" | "dotnet" | "swift" | "zig" => match sub {
            "test" => Test,
            "build" | "publish" | "vet" => Build,
            _ => Other,
        },
        "python" | "python3" | "py" => {
            let module = rest
                .iter()
                .copied()
                .skip_while(|w| *w != "-m")
                .nth(1)
                .unwrap_or("");
            match module {
                "pytest" | "unittest" | "tox" | "nox" => Test,
                "build" | "compileall" => Build,
                _ => Other,
            }
        }
        "pytest" | "jest" | "vitest" | "mocha" | "ctest" | "tox" | "nox" | "rspec" | "phpunit" => {
            Test
        }
        "make" | "nmake" | "ninja" | "cmake" | "gradle" | "gradlew" | "mvn" | "msbuild" | "tsc"
        | "rustc" | "gcc" | "g++" | "clang" | "cl" | "javac" | "bazel" => match named(sub) {
            Test => Test,
            _ => Build,
        },
        _ => Other,
    }
}

/// A check's build and run times, from the claims runner's measurements or cargo's
/// `Finished … in 1m 05s` line, followed by the run (`Running …` of cargo test, `Starting …` of
/// nextest). None for a check that only builds or doesn't say.
pub fn check_split(output: &str, ms: u64) -> Option<(u64, u64)> {
    if let Some((_, times)) = output.lines().next()?.rsplit_once("claims build: ")
        && let Some((build, run)) = times.split_once("ms; tests: ")
        && let Ok(build) = build.parse::<u64>()
        && let Some(run) = run.strip_suffix("ms").and_then(|s| s.parse::<u64>().ok())
        && build.checked_add(run) == Some(ms)
    {
        return Some((build, run));
    }
    let mut built = None;
    for line in output.lines() {
        let line = line.trim_start();
        if line.starts_with("Finished ") {
            built = line
                .rsplit_once(" in ")
                .and_then(|(_, took)| cargo_elapsed(took));
        } else if line.starts_with("Running ")
            || line.starts_with("Starting ")
            || line.starts_with("Doc-tests ")
        {
            let build = built?.min(ms);
            return Some((build, ms - build));
        }
    }
    None
}

/// Cargo's elapsed time, as `0.35s`, `41.23s`, `1m 05s` or `1h 02m 03s`, in milliseconds.
fn cargo_elapsed(text: &str) -> Option<u64> {
    let mut total = 0.0_f64;
    let mut parts = 0;
    for part in text.split_whitespace() {
        let (number, unit) = part.split_at(part.find(|c: char| c.is_ascii_alphabetic())?);
        let number: f64 = number.parse().ok()?;
        total += number
            * match unit {
                "h" => 3_600_000.0,
                "m" => 60_000.0,
                "s" => 1_000.0,
                "ms" => 1.0,
                _ => return None,
            };
        parts += 1;
    }
    (parts > 0 && total.is_finite() && total >= 0.0).then(|| total.round() as u64)
}

/// Records one attempt's tool calls, model turns and load as its model runs. Clones share what
/// they record; two are equal when they share it.
#[derive(Clone, Default)]
pub struct TimingRecorder(Arc<Mutex<Recording>>);

impl std::fmt::Debug for TimingRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TimingRecorder")
    }
}

impl PartialEq for TimingRecorder {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for TimingRecorder {}

#[derive(Default)]
struct Recording {
    /// Calls in progress by id, with when each started.
    open: HashMap<String, (ToolKind, Option<ShellClass>, Instant)>,
    /// Copilot's shells that run on by id, with their command's class, for the calls that read
    /// or write them later.
    shells: HashMap<String, ShellClass>,
    calls: Vec<ToolCall>,
    kinds: BTreeMap<ToolKind, Total>,
    shell: BTreeMap<ShellClass, Total>,
    turns: Vec<ModelTurn>,
    provider: ProviderTime,
    /// The failed tries and rate-limit waits since the last turn, for the next.
    retries: u32,
    rate_limited_at: Option<Instant>,
    rate_limit_wait_ms: u64,
    load: Load,
    cpu_sum: u64,
    memory_sum: u128,
    memory_samples: u32,
    /// When the machine was suspended while the model ran (see [`sampling_load`]), the first
    /// [`MAX_LISTED`]: left out of the durations it times itself.
    slept: Vec<(Instant, Instant)>,
    /// Where its turn's MCP tool calls are counted as they run, for the asker (#2757).
    tools: Option<crate::tool_progress::ToolTally>,
    /// Where its run's MCP tool calls are named, when its caller asked (#3799).
    named: Option<McpCalls>,
}

impl Recording {
    /// The awake time from `from` to `to`: on Windows `Instant` goes on while the machine is
    /// in standby, and a suspension isn't time a call or the model spent.
    fn awake_ms(&self, from: Instant, to: Instant) -> u64 {
        let asleep: Duration = self
            .slept
            .iter()
            .map(|&(start, end)| end.min(to).saturating_duration_since(start.max(from)))
            .sum();
        millis(to.saturating_duration_since(from).saturating_sub(asleep))
    }

    fn call(&mut self, call: ToolCall) {
        let ms = call.ms.min(LONGEST_MS);
        let call = ToolCall { ms, ..call };
        add(self.kinds.entry(call.kind).or_default(), ms);
        if call.kind == ToolKind::Shell {
            add(
                self.shell
                    .entry(call.class.unwrap_or_default())
                    .or_default(),
                ms,
            );
        }
        if self.calls.len() < MAX_LISTED {
            self.calls.push(call);
        }
    }

    fn waited(&mut self, now: Instant) {
        if let Some(at) = self.rate_limited_at.take() {
            self.rate_limit_wait_ms += self.awake_ms(at, now);
        }
    }

    /// A run ended at `now`: no end event comes for a call still open once its events stop, so
    /// it counts until then, and the retries and rate-limit wait since its last turn, which no
    /// turn will take now, go to the provider's.
    fn run_ended(&mut self, now: Instant) {
        let open: Vec<String> = self.open.keys().cloned().collect();
        for id in open {
            if let Some((kind, class, at)) = self.open.remove(&id) {
                let ms = self.awake_ms(at, now);
                self.call(ToolCall { kind, class, ms });
            }
        }
        self.waited(now);
        let retries = std::mem::take(&mut self.retries);
        let wait = std::mem::take(&mut self.rate_limit_wait_ms).min(LONGEST_MS);
        self.provider.retries = self.provider.retries.saturating_add(retries);
        self.provider.rate_limit_wait_ms = self.provider.rate_limit_wait_ms.saturating_add(wait);
    }

    fn turn(&mut self, first_token_ms: Option<u64>, ms: u64) {
        let turn = ModelTurn {
            first_token_ms: first_token_ms.map(|n| n.min(LONGEST_MS)),
            ms: ms.min(LONGEST_MS),
            retries: std::mem::take(&mut self.retries),
            rate_limit_wait_ms: std::mem::take(&mut self.rate_limit_wait_ms).min(LONGEST_MS),
        };
        let provider = &mut self.provider;
        provider.turns = provider.turns.saturating_add(1);
        provider.ms = provider.ms.saturating_add(turn.ms);
        provider.first_token_ms = provider
            .first_token_ms
            .saturating_add(turn.first_token_ms.unwrap_or(0));
        provider.retries = provider.retries.saturating_add(turn.retries);
        provider.rate_limit_wait_ms = provider
            .rate_limit_wait_ms
            .saturating_add(turn.rate_limit_wait_ms);
        if self.turns.len() < MAX_LISTED {
            self.turns.push(turn);
        }
    }
}

fn add(total: &mut Total, ms: u64) {
    total.calls = total.calls.saturating_add(1);
    total.ms = total.ms.saturating_add(ms);
}

impl TimingRecorder {
    fn with<T>(&self, f: impl FnOnce(&mut Recording) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }

    /// Tool call `id` of `kind` started at `now`.
    pub fn tool_started(&self, id: &str, kind: ToolKind, class: Option<ShellClass>, now: Instant) {
        self.with(|r| {
            r.open.insert(id.to_owned(), (kind, class, now));
        });
    }

    /// Tool call `id` ended at `now`.
    pub fn tool_ended(&self, id: &str, now: Instant) {
        self.with(|r| {
            if let Some((kind, class, at)) = r.open.remove(id) {
                let ms = r.awake_ms(at, now);
                r.call(ToolCall { kind, class, ms });
            }
        });
    }

    /// A tool call as its runner timed it.
    pub fn tool_call(&self, kind: ToolKind, class: Option<ShellClass>, ms: u64) {
        let class = (kind == ToolKind::Shell).then(|| class.unwrap_or_default());
        self.with(|r| r.call(ToolCall { kind, class, ms }));
    }

    /// A model call failed at `now` and is tried again: on a rate limit, the wait lasts until
    /// the next call starts.
    pub fn model_call_failed(&self, rate_limited: bool, now: Instant) {
        self.with(|r| {
            r.retries = r.retries.saturating_add(1);
            if rate_limited {
                r.rate_limited_at.get_or_insert(now);
            }
        });
    }

    /// A model call started at `now`.
    pub fn model_call_started(&self, now: Instant) {
        self.with(|r| r.waited(now));
    }

    /// A model call answered at `now`, after `ms`, its first token after `first_token_ms`.
    pub fn turn(&self, first_token_ms: Option<u64>, ms: u64, now: Instant) {
        self.with(|r| {
            r.waited(now);
            r.turn(first_token_ms, ms);
        });
    }

    /// The machine was suspended from `from` to `to`.
    pub fn slept(&self, from: Instant, to: Instant) {
        self.with(|r| {
            if r.slept.len() < MAX_LISTED {
                r.slept.push((from, to));
            }
        });
    }

    /// The awake time from `from` to `to` (see [`TimingRecorder::slept`]).
    pub fn awake_ms(&self, from: Instant, to: Instant) -> u64 {
        self.with(|r| r.awake_ms(from, to))
    }

    /// A reading of the machine's load.
    pub fn load(&self, sample: LoadSample) {
        self.with(|r| {
            let load = &mut r.load;
            load.samples = load.samples.saturating_add(1);
            if let Some(cpu) = sample.cpu_percent {
                let cpu = cpu.min(100);
                load.cpu_samples += 1;
                load.cpu_peak = load.cpu_peak.max(Some(cpu));
                load.cpu_busy += u32::from(cpu >= BUSY_CPU);
                r.cpu_sum += u64::from(cpu);
                load.cpu_avg = Some((r.cpu_sum / u64::from(load.cpu_samples)) as u32);
            }
            if let Some(memory) = sample.memory_available {
                r.memory_samples += 1;
                r.memory_sum += u128::from(memory);
                load.memory_available_min =
                    Some(load.memory_available_min.map_or(memory, |m| m.min(memory)));
                load.memory_available_avg =
                    Some((r.memory_sum / u128::from(r.memory_samples)) as u64);
            }
            if let Some(tasks) = sample.other_tasks {
                load.task_samples += 1;
                load.other_tasks_sum = load.other_tasks_sum.saturating_add(tasks);
                load.other_tasks_peak = load.other_tasks_peak.max(tasks);
            }
        });
    }

    /// Counts the MCP tool calls of the Copilot events it notes in `tally` too.
    pub fn count_tools(&self, tally: crate::tool_progress::ToolTally) {
        self.with(|r| r.tools = Some(tally));
    }

    /// Names the MCP tools its run calls in `calls` too, whatever its provider.
    pub fn name_calls(&self, calls: McpCalls) {
        self.with(|r| r.named = Some(calls));
    }

    /// Notes a Copilot session event of type `kind` with `data`, seen at `now`.
    pub fn note_copilot_event(&self, kind: &str, data: &Value, now: Instant) {
        if let Some(tally) = self.with(|r| r.tools.clone()) {
            tally.note_copilot_event(kind, data);
        }
        if let Some(calls) = self.with(|r| r.named.clone()) {
            calls.note_copilot_event(kind, data);
        }
        match kind {
            "tool.execution_start" => {
                let Some(id) = data["toolCallId"].as_str() else {
                    return;
                };
                let tool = data["toolName"].as_str().unwrap_or_default();
                let mcp = data["mcpServerName"]
                    .as_str()
                    .is_some_and(|server| !server.is_empty());
                let kind = if mcp {
                    ToolKind::Mcp
                } else {
                    super::copilot::tool_kind(tool)
                };
                let class = (kind == ToolKind::Shell).then(|| {
                    let args = &data["arguments"];
                    let shell_id = args["shellId"].as_str();
                    match args["command"].as_str() {
                        Some(command) if !tool.contains('_') => {
                            let class = shell_class(command);
                            if let Some(shell) = shell_id {
                                self.with(|r| r.shells.insert(shell.to_owned(), class));
                            }
                            class
                        }
                        _ => shell_id
                            .and_then(|shell| self.with(|r| r.shells.get(shell).copied()))
                            .unwrap_or_default(),
                    }
                });
                self.tool_started(id, kind, class, now);
            }
            "tool.execution_complete" => {
                if let Some(id) = data["toolCallId"].as_str() {
                    self.tool_ended(id, now);
                }
            }
            "model.call_start" => self.model_call_started(now),
            "model.call_failure" => {
                let said = |key: &str| {
                    data[key]
                        .as_str()
                        .is_some_and(|text| text.to_ascii_lowercase().contains("rate"))
                };
                let limited = data["statusCode"].as_i64() == Some(429)
                    || said("errorCode")
                    || said("errorType");
                self.model_call_failed(limited, now);
            }
            "assistant.usage" => {
                let ms = |value: &Value| {
                    value
                        .as_f64()
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .map(|n| n.round() as u64)
                };
                if let Some(total) = ms(&data["duration"]) {
                    self.turn(ms(&data["timeToFirstTokenMs"]), total, now);
                }
            }
            _ => {}
        }
    }

    /// Records what the Node bridge says its run, started at `started`, spent (`{"calls":
    /// [{kind, command, server, tool, failed, at, ms}], "turns": [{at, ms, first_token_ms,
    /// retries, rate_limit_wait_ms}]}`, `at` in ms since the run started), read leniently: an
    /// entry it can't read is left out. A shell call's `command` (its first words) is classed
    /// here and not kept, and an MCP call's `server` and `tool` go only to
    /// [`TimingRecorder::name_calls`]. Where an entry says when it started, the time the machine
    /// slept is left out.
    pub fn bridge_report(&self, report: &Value, started: Instant) {
        let list = |key: &str| report[key].as_array().cloned().unwrap_or_default();
        let awake = |entry: &Value, ms: u64| match entry["at"].as_u64() {
            Some(at) => {
                let from = started + Duration::from_millis(at.min(LONGEST_MS));
                self.awake_ms(from, from + Duration::from_millis(ms.min(LONGEST_MS)))
            }
            None => ms,
        };
        let named = self.with(|r| r.named.clone());
        for entry in list("calls") {
            if let Some(calls) = &named {
                calls.note_bridge_call(&entry);
            }
            let command = entry["command"].as_str().map(shell_class);
            if let Ok(call) = serde_json::from_value::<ToolCall>(entry.clone()) {
                let class = match call.kind {
                    ToolKind::Shell => call.class.or(command),
                    _ => None,
                };
                self.tool_call(call.kind, class, awake(&entry, call.ms));
            }
        }
        for entry in list("turns") {
            if let Ok(turn) = serde_json::from_value::<ModelTurn>(entry.clone()) {
                let ms = awake(&entry, turn.ms);
                self.with(|r| {
                    r.retries = r.retries.saturating_add(turn.retries);
                    r.rate_limit_wait_ms =
                        r.rate_limit_wait_ms.saturating_add(turn.rate_limit_wait_ms);
                    r.turn(turn.first_token_ms, ms);
                });
            }
        }
    }

    /// What it recorded, for attempt `attempt` whose model ran `model_ms`: a call still in
    /// progress counts until `now`, and so does a rate-limit wait.
    fn finish(
        &self,
        attempt: u32,
        model_ms: u64,
        checks: Vec<CheckTime>,
        now: Instant,
    ) -> AttemptTiming {
        self.with(|r| {
            r.run_ended(now);
            AttemptTiming {
                attempt,
                model_ms,
                calls: r.calls.clone(),
                kinds: r.kinds.clone(),
                shell: r.shell.clone(),
                turns: r.turns.clone(),
                provider: (r.provider != ProviderTime::default()).then_some(r.provider),
                load: (r.load.samples > 0).then_some(r.load),
                checks,
            }
        })
    }
}

/// The timing of a task's attempts, one recorder each: an attempt's runs that resolve conflicts
/// or go on on another model add to it.
#[derive(Default)]
pub struct Attempts(Vec<Attempt>);

struct Attempt {
    attempt: u32,
    recorder: TimingRecorder,
    model_ms: u64,
    checks: Vec<CheckTime>,
}

impl Attempts {
    fn entry(&mut self, attempt: u32) -> &mut Attempt {
        let at = match self.0.iter().position(|a| a.attempt == attempt) {
            Some(at) => at,
            None => {
                self.0.push(Attempt {
                    attempt,
                    recorder: TimingRecorder::default(),
                    model_ms: 0,
                    checks: Vec::new(),
                });
                self.0.len() - 1
            }
        };
        &mut self.0[at]
    }

    /// The recorder of attempt `attempt`.
    pub fn recorder(&mut self, attempt: u32) -> TimingRecorder {
        self.entry(attempt).recorder.clone()
    }

    /// Attempt `attempt`'s model ran from `from` to `to`: its awake time counts, and what its
    /// run left open ends at `to`.
    pub fn ran(&mut self, attempt: u32, from: Instant, to: Instant) {
        let entry = self.entry(attempt);
        let took = entry.recorder.awake_ms(from, to);
        entry.model_ms = entry.model_ms.saturating_add(took);
        entry.recorder.with(|r| r.run_ended(to));
    }

    /// Attempt `attempt`'s checks, as they ran.
    pub fn checked(&mut self, attempt: u32, results: &[CheckResult]) {
        // A reused run's time already counts in the model session.
        self.entry(attempt).checks = results
            .iter()
            .filter(|r| r.reuse_note().is_none())
            .map(CheckTime::of)
            .collect();
    }

    /// Each attempt's timing.
    pub fn finish(self) -> Vec<AttemptTiming> {
        let now = Instant::now();
        self.0
            .into_iter()
            .map(|a| a.recorder.finish(a.attempt, a.model_ms, a.checks, now))
            .collect()
    }
}

/// `work`, with `recorder` given a reading of `sample` when it starts and every
/// [`LOAD_EVERY`] until it ends. A tick that ends much later than asked for (as
/// [`crate::awake::counted`] counts it) is time the machine was suspended.
pub async fn sampling_load<T>(
    recorder: &TimingRecorder,
    sample: impl Fn() -> Option<LoadSample>,
    work: impl Future<Output = T>,
) -> T {
    tokio::pin!(work);
    loop {
        if let Some(reading) = sample() {
            recorder.load(reading);
        }
        let tick = tokio::time::Instant::now();
        let out = tokio::select! {
            out = &mut work => Some(out),
            () = tokio::time::sleep(LOAD_EVERY) => None,
        };
        let took = tick.elapsed();
        if crate::awake::counted(LOAD_EVERY, took) < took {
            recorder.slept(tick.into_std(), (tick + took).into_std());
        }
        if let Some(out) = out {
            return out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_attempt_records_each_tool_kinds_time() {
        let recorder = TimingRecorder::default();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let event =
            |kind: &str, data: Value, ms: u64| recorder.note_copilot_event(kind, &data, at(ms));
        let start = |id: &str, tool: &str, arguments: Value, ms: u64| {
            event(
                "tool.execution_start",
                json!({"toolCallId": id, "toolName": tool, "arguments": arguments}),
                ms,
            );
        };
        let end = |id: &str, ms: u64| {
            event("tool.execution_complete", json!({"toolCallId": id}), ms);
        };
        event("model.call_start", json!({}), 0);
        event(
            "assistant.usage",
            json!({"duration": 1500, "timeToFirstTokenMs": 400.4}),
            1500,
        );
        start("r1", "view", json!({"path": "src/lib.rs"}), 1_500);
        end("r1", 1_700);
        start("r2", "grep", json!({"pattern": "fn main"}), 1_700);
        end("r2", 2_000);
        start("e1", "edit", json!({"path": "src/lib.rs"}), 2_000);
        end("e1", 2_250);
        start(
            "s1",
            "powershell",
            json!({"command": "cargo test --locked x"}),
            2_250,
        );
        end("s1", 32_250);
        start(
            "s2",
            "bash",
            json!({"command": "cargo build", "mode": "async", "shellId": "b"}),
            32_250,
        );
        end("s2", 33_250);
        start(
            "s3",
            "read_bash",
            json!({"shellId": "b", "delay": 60}),
            33_250,
        );
        end("s3", 93_250);
        // A check the model runs through Proofkin's MCP server, still running at the end.
        event(
            "tool.execution_start",
            json!({"toolCallId": "m1", "toolName": "run_check",
                   "mcpServerName": "proofkin-checks", "arguments": {"name": "fmt"}}),
            93_250,
        );
        event(
            "tool.execution_start",
            json!({"toolCallId": "m2", "toolName": "search", "mcpServerName": "docs"}),
            93_250,
        );
        end("m2", 94_250);
        // The provider was rate limited, then answered.
        event("model.call_failure", json!({"statusCode": 429}), 95_000);
        event("model.call_start", json!({}), 125_000);
        event("assistant.usage", json!({"duration": 2000}), 127_000);

        let mut attempts = Attempts::default();
        attempts.0.push(Attempt {
            attempt: 1,
            recorder: recorder.clone(),
            model_ms: 130_000,
            checks: Vec::new(),
        });
        let timing = attempts.finish().remove(0);
        let total = |calls, ms| Total { calls, ms };
        assert_eq!(timing.kinds[&ToolKind::Read], total(2, 500));
        assert_eq!(timing.kinds[&ToolKind::Edit], total(1, 250));
        assert_eq!(timing.kinds[&ToolKind::Shell], total(3, 91_000));
        assert_eq!(
            timing.kinds[&ToolKind::Mcp].calls,
            2,
            "an unfinished call counts too"
        );
        assert_eq!(timing.shell[&ShellClass::Test], total(1, 30_000));
        // Reading the output of a build that runs on is build time.
        assert_eq!(timing.shell[&ShellClass::Build], total(2, 61_000));
        assert_eq!(
            timing.turns,
            vec![
                ModelTurn {
                    first_token_ms: Some(400),
                    ms: 1_500,
                    ..ModelTurn::default()
                },
                ModelTurn {
                    first_token_ms: None,
                    ms: 2_000,
                    retries: 1,
                    rate_limit_wait_ms: 30_000,
                },
            ]
        );
        assert_eq!(timing.provider.unwrap().ms, 3_500);
        assert_eq!(timing.calls.len(), 8);
        assert_eq!(timing.model_ms, 130_000);
    }

    #[test]
    fn a_shell_command_is_classed_by_its_first_words_and_keeps_no_arguments_or_output() {
        for (command, class) in [
            ("cargo test --locked --lib plan::waits", ShellClass::Test),
            ("cargo nextest run -p proofkin", ShellClass::Test),
            ("cargo +nightly build --release", ShellClass::Build),
            (
                "cargo clippy --all-targets -- -D warnings",
                ShellClass::Build,
            ),
            ("cd C:\\repo && cargo test x", ShellClass::Test),
            ("RUST_LOG=debug cargo check", ShellClass::Build),
            ("git --no-pager diff HEAD~1", ShellClass::Git),
            ("C:\\Git\\cmd\\git.exe status", ShellClass::Git),
            ("npm run build:prod", ShellClass::Build),
            ("npm test", ShellClass::Test),
            ("node --test tests/x.test.cjs", ShellClass::Test),
            ("bash -lc \"cargo test -q\"", ShellClass::Test),
            ("pwsh -Command cargo build", ShellClass::Build),
            ("python -m pytest -k slow", ShellClass::Test),
            ("go vet ./...", ShellClass::Build),
            ("ls -la; cargo test", ShellClass::Other),
            ("echo cargo test", ShellClass::Other),
            ("Get-Content src\\main.rs", ShellClass::Other),
            ("", ShellClass::Other),
        ] {
            assert_eq!(shell_class(command), class, "{command}");
        }

        // What the result keeps of a shell call: its kind, class and time, not its words.
        let recorder = TimingRecorder::default();
        let t0 = Instant::now();
        let secret = "cargo test --locked secret_test_name -- --exact";
        recorder.note_copilot_event(
            "tool.execution_start",
            &json!({"toolCallId": "c", "toolName": "powershell",
                    "arguments": {"command": secret, "description": "private words"}}),
            t0,
        );
        recorder.note_copilot_event(
            "tool.execution_complete",
            &json!({"toolCallId": "c", "result": {"content": "test secret_test_name ... ok"}}),
            t0 + Duration::from_secs(5),
        );
        recorder.bridge_report(
            &json!({
                "calls": [
                    {"kind": "shell", "ms": 7, "command": "cargo build --secret-flag"},
                    {"kind": "edit", "ms": 2, "command": "git push secret"},
                ],
                "turns": [{"ms": 3, "text": "the model's private answer"}],
            }),
            t0,
        );
        let mut attempts = Attempts::default();
        attempts.0.push(Attempt {
            attempt: 2,
            recorder,
            model_ms: 6_000,
            checks: Vec::new(),
        });
        let timing = attempts.finish();
        let sent = serde_json::to_string(&timing).unwrap();
        for word in [
            "secret", "--locked", "--exact", "private", "cargo", "content",
        ] {
            assert!(!sent.contains(word), "{word} is in {sent}");
        }
        assert_eq!(
            timing[0].calls,
            vec![
                ToolCall {
                    kind: ToolKind::Shell,
                    class: Some(ShellClass::Test),
                    ms: 5_000,
                },
                ToolCall {
                    kind: ToolKind::Shell,
                    class: Some(ShellClass::Build),
                    ms: 7,
                },
                ToolCall {
                    kind: ToolKind::Edit,
                    class: None,
                    ms: 2,
                },
            ]
        );
        // It reads back as it was sent; a kind a newer worker names reads as other.
        let read: Vec<AttemptTiming> = serde_json::from_str(&sent).unwrap();
        assert_eq!(read, timing);
        let newer: ToolCall = serde_json::from_value(json!({"kind": "browser", "ms": 1})).unwrap();
        assert_eq!(newer.kind, ToolKind::Other);
    }

    #[test]
    fn a_checks_build_time_is_apart_from_its_run_where_cargo_says() {
        let test = "   Compiling proofkin v1.0.0\n    Finished `test` profile [unoptimized] \
                    target(s) in 1m 05s\n     Running unittests src/lib.rs\ntest result: ok";
        assert_eq!(check_split(test, 90_000), Some((65_000, 25_000)));
        let nextest = "    Finished `test` profile target(s) in 41.25s\n    Starting 12 tests \
                       across 2 binaries";
        assert_eq!(check_split(nextest, 50_000), Some((41_250, 8_750)));
        let clippy = "    Finished `dev` profile target(s) in 3m 10s";
        assert_eq!(check_split(clippy, 190_000), None);
        assert_eq!(check_split("all good", 10), None);
    }

    #[tokio::test(start_paused = true)]
    async fn the_machines_load_is_sampled_while_the_model_runs() {
        let recorder = TimingRecorder::default();
        let readings = Mutex::new(vec![
            LoadSample {
                cpu_percent: Some(95),
                memory_available: Some(4 << 30),
                other_tasks: Some(4),
            },
            LoadSample {
                cpu_percent: Some(70),
                memory_available: Some(2 << 30),
                other_tasks: Some(2),
            },
            LoadSample::default(),
        ]);
        let sample = || readings.lock().unwrap().pop();
        sampling_load(
            &recorder,
            sample,
            tokio::time::sleep(Duration::from_secs(70)),
        )
        .await;
        let mut attempts = Attempts::default();
        attempts.0.push(Attempt {
            attempt: 1,
            recorder,
            model_ms: 70_000,
            checks: Vec::new(),
        });
        let load = attempts.finish()[0].load.unwrap();
        assert_eq!(
            load,
            Load {
                samples: 3,
                cpu_avg: Some(82),
                cpu_peak: Some(95),
                cpu_busy: 1,
                cpu_samples: 2,
                memory_available_avg: Some(3 << 30),
                memory_available_min: Some(2 << 30),
                other_tasks_sum: 6,
                other_tasks_peak: 4,
                task_samples: 2,
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn time_the_machine_slept_is_left_out_of_calls_turns_and_the_model_time() {
        let now = || tokio::time::Instant::now().into_std();
        let recorder = TimingRecorder::default();
        let started = now();
        recorder.tool_started("s", ToolKind::Shell, Some(ShellClass::Test), started);
        let (done, finished) = tokio::sync::oneshot::channel::<()>();
        let sampled = recorder.clone();
        let run = tokio::spawn(async move {
            sampling_load(&sampled, || None, async { finished.await.ok() }).await;
        });
        tokio::task::yield_now().await;
        // Seven hours in standby during the first tick, then 45 s awake.
        tokio::time::advance(Duration::from_secs(7 * 60 * 60)).await;
        tokio::time::sleep(Duration::from_secs(45)).await;
        recorder.tool_ended("s", now());
        done.send(()).unwrap();
        run.await.unwrap();
        // The bridge's call and turn that spanned the standby, timed by its own clock.
        recorder.bridge_report(
            &json!({
                "calls": [{"kind": "read", "at": 0, "ms": 25_205_000}],
                "turns": [{"at": 25_200_000, "ms": 10_000}],
            }),
            started,
        );

        let mut attempts = Attempts::default();
        attempts.0.push(Attempt {
            attempt: 1,
            recorder,
            model_ms: 0,
            checks: Vec::new(),
        });
        attempts.ran(1, started, now());
        let timing = attempts.finish().remove(0);
        assert_eq!(timing.model_ms, 45_000);
        assert_eq!(timing.shell[&ShellClass::Test].ms, 45_000);
        assert_eq!(timing.kinds[&ToolKind::Read].ms, 5_000);
        assert_eq!(
            timing.turns[0].ms, 10_000,
            "a turn after the standby counts whole"
        );
    }

    /// A Copilot run that ends with a call open and a rate-limit wait pending, as on a timeout
    /// or a session error, counts them until it ended, not until the task finishes later.
    #[test]
    fn a_runs_open_calls_and_rate_limit_waits_end_with_the_run() {
        let started = Instant::now()
            .checked_sub(Duration::from_secs(2 * 60 * 60))
            .unwrap();
        let at = |secs: u64| started + Duration::from_secs(secs);
        let recorder = TimingRecorder::default();
        recorder.note_copilot_event(
            "tool.execution_start",
            &json!({"toolCallId": "t", "toolName": "powershell",
                    "arguments": {"command": "cargo test"}}),
            at(0),
        );
        recorder.note_copilot_event("model.call_failure", &json!({"statusCode": 429}), at(60));
        recorder.note_copilot_event("model.call_failure", &json!({"statusCode": 429}), at(120));
        let mut attempts = Attempts::default();
        attempts.0.push(Attempt {
            attempt: 1,
            recorder,
            model_ms: 0,
            checks: Vec::new(),
        });
        attempts.ran(1, started, at(300));
        let timing = attempts.finish().remove(0);
        assert_eq!(timing.shell[&ShellClass::Test].ms, 300_000);
        assert!(timing.turns.is_empty());
        assert_eq!(
            timing.provider,
            Some(ProviderTime {
                retries: 2,
                rate_limit_wait_ms: 240_000,
                ..ProviderTime::default()
            })
        );
    }

    #[test]
    fn a_recorder_counting_tools_passes_mcp_calls_to_the_turns_tally_as_they_run() {
        let recorder = TimingRecorder::default();
        let tools = crate::tool_progress::ToolTally::default();
        tools.counted_elsewhere("workiq");
        recorder.count_tools(tools.clone());
        let now = Instant::now();
        let start = |id: &str, server: &str| {
            let data = json!({"toolCallId": id, "toolName": "t", "mcpServerName": server});
            recorder.note_copilot_event("tool.execution_start", &data, now);
        };
        start("docs", "mcp-docs");
        start("m365", "mcp-workiq");
        let summary = tools.summary().unwrap();
        assert_eq!(
            summary.running, 1,
            "Work IQ's calls are counted by its client"
        );
        let end = json!({"toolCallId": "docs", "success": true});
        recorder.note_copilot_event("tool.execution_complete", &end, now);
        let summary = tools.summary().unwrap();
        assert_eq!((summary.running, summary.complete), (0, 1));
        assert_eq!(summary.category, crate::tool_progress::ToolCategory::Tool);
    }
}
