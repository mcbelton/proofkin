//! A plan step's activity log (#2783): one short, timestamped line for each key event of each
//! of its attempts, and of each attempt of a pull request step's rounds. A file the model
//! edited (its path, `+n/−m`), a command or test it ran and how that ended, a check that ran
//! and its result, a tool that was missing or failed, a commit made or pushed. A command that
//! failed also keeps why, within limits ([`Failure`], #4447). Never a diff nor any other
//! output, and redacted as the rest of the run's record is (see [`crate::redact`]).
//!
//! The member running the step keeps its current attempt's log ([`AttemptLog`]) and sends it
//! whole with each progress it reports ([`crate::protocol::Progress::log`]), so its checks' and
//! commit's progress carry it too. Each log keeps its newest [`MAX_LINES`] lines, counting
//! the ones it left out. The boss keeps each step's logs beside the run's record
//! (`runs/<run>/activity.json`, see [`RunActivity`]), so they stay once the step ended, after
//! the boss's agent restarted, and in a run that resumes it; the step's card shows them
//! ([`ActivityView`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::llm::sandbox_notice::{self, Blocked};

/// The most lines an attempt's log keeps: the oldest go first, counted in
/// [`RoundLog::left_out`].
pub const MAX_LINES: usize = 200;
/// How many of its newest events a step's card shows at a glance.
pub const LATEST: usize = 3;
/// The most characters a line keeps.
const MAX_TEXT: usize = 160;
/// The most characters of them that what the sandbox blocked takes: the rest say which command
/// failed, and how.
const MAX_REASON: usize = 100;
/// The most bytes each text of a [`Failure`] keeps.
const MAX_FAILURE_TEXT: usize = 4 * 1024;
/// The most lines of its output a failed command keeps.
const MAX_OUTPUT_LINES: usize = 30;
/// The most bytes the [`Failure`]s of one attempt keep in all, the oldest going first: about
/// what its lines' own texts come to at most ([`MAX_LINES`] of [`MAX_TEXT`]), as each progress
/// carries the whole log.
const MAX_FAILURES: usize = 32 * 1024;
/// The most attempt logs the boss keeps for a step: the oldest go first.
const MAX_ROUNDS: usize = 30;
/// The file beside the run's record that keeps its steps' logs.
pub const FILE: &str = "activity.json";

/// What a line of the log is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// Why the boss sent a pull request step to this member.
    Placement,
    /// A file the model edited.
    Edit,
    /// A command or test the model ran.
    Command,
    /// A check that ran: the model's own, through the checks tool, or the step's.
    Check,
    /// A tool that was missing or failed.
    Tool,
    /// The work committed.
    Commit,
    /// A commit pushed.
    Push,
    /// A kind a newer member reports.
    #[serde(other)]
    Other,
}

/// The kind of thing the sandbox blocked of a failed command (#4915).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedKind {
    /// The network.
    Network,
    /// A socket on the member's own computer.
    Socket,
    /// A file or folder.
    Path,
    /// A kind a newer member reports.
    #[serde(other)]
    Other,
}

/// What a failed command's line says was `blocked`, with its kind.
fn blocked_words(blocked: &Blocked) -> (BlockedKind, String) {
    match blocked {
        Blocked::Network(host) => {
            let host = host.as_ref().map(|host| format!(": couldn't reach {host}"));
            (
                BlockedKind::Network,
                format!("The sandbox has no network{}", host.unwrap_or_default()),
            )
        }
        Blocked::Socket => (
            BlockedKind::Socket,
            "The sandbox blocks sockets on this computer".to_owned(),
        ),
        Blocked::Path(path) => (
            BlockedKind::Path,
            format!("The sandbox blocks this path: {path}"),
        ),
    }
}

/// The line `text` of a failed command with `reason` after it. What doesn't fit is cut from the
/// command, so that the line still says how it ended.
fn with_reason(text: &str, reason: &str) -> String {
    let (text, reason) = (clean(text, MAX_TEXT), clean(reason, MAX_REASON));
    let over = (text.chars().count() + 2 + reason.chars().count()).saturating_sub(MAX_TEXT);
    if over == 0 {
        return format!("{text}. {reason}");
    }
    let (command, how) = match text.rfind("`: ") {
        Some(at) => text.split_at(at),
        None => (text.as_str(), ""),
    };
    let kept = command.chars().count().saturating_sub(over + 1);
    let command: String = command.chars().take(kept).collect();
    format!("{command}…{how}. {reason}")
}

/// Why a command failed (#4447). A line of anything else has none of it, nor has one of an
/// older member, or one whose newer ones fill [`MAX_FAILURES`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// The whole command, from its start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The tool's error, from its start, when the call itself failed or was refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What the command exited with, when it ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// The end of the output of a command that ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

impl Failure {
    /// It redacted, without the Copilot runtime's sandbox text and within its limits; and what
    /// the sandbox blocked, if it had that text, or had it before (`noticed`), and says so
    /// itself. That is read once it is redacted, and before it is cut (#4915).
    fn cleaned(self, noticed: bool) -> (Self, Option<Blocked>) {
        let exit_code = self.exit_code.filter(|code| *code != 0);
        let error = self.error.filter(|_| exit_code.is_none());
        let output = self.output.filter(|_| exit_code.is_some());
        let mut blocked = None;
        let mut own = |text: String| {
            let text = readable(&text);
            match sandbox_notice::recognize(&text, true, exit_code) {
                Some(found) => {
                    blocked = found.blocked;
                    found.output
                }
                None => {
                    if noticed {
                        blocked = sandbox_notice::blocked(&text, exit_code);
                    }
                    text
                }
            }
        };
        let (error, output) = (error.map(&mut own), output.map(&mut own));
        let failure = Self {
            command: self.command.and_then(|text| kept_start(&readable(&text))),
            error: error.and_then(|text| kept_start(&text)),
            exit_code,
            output: output.and_then(|text| kept_end(&text)),
        };
        (failure, blocked)
    }

    /// Whether it still has the runtime's text, as one that an older release kept can.
    fn has_notice(&self) -> bool {
        [&self.error, &self.output]
            .into_iter()
            .flatten()
            .any(|text| sandbox_notice::recognize(text, true, None).is_some())
    }

    /// How many bytes its texts take.
    fn size(&self) -> usize {
        [&self.command, &self.error, &self.output]
            .into_iter()
            .flatten()
            .map(String::len)
            .sum()
    }
}

static CODES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[ -/]*[0-~])")
        .expect("valid regex")
});

/// Where the terminal code that `text` ends inside of starts, if it does.
pub(crate) fn started_code(text: &str) -> Option<usize> {
    static STARTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1b(?:\[[0-?]*[ -/]*|\][^\x07\x1b]*\x1b?|[ -/]*)\z").expect("valid regex")
    });
    STARTED.find(text).map(|code| code.start())
}

/// `text` without its terminal codes, but for one it ends inside of: what comes next ends it.
pub(crate) fn without_codes(text: &str) -> String {
    let (whole, started) = text.split_at(started_code(text).unwrap_or(text.len()));
    format!("{}{started}", CODES.replace_all(whole, ""))
}

/// `text` with its lines kept, without terminal codes or other control characters, redacted.
/// The codes go first: one right before a secret would hide where the secret starts. The other
/// control characters go once it is redacted, as one can be all that ends a secret (the NUL
/// between two variables of `/proc/self/environ`), and it is redacted again without them.
fn readable(text: &str) -> String {
    let text = crate::redact::redact(&CODES.replace_all(text, "")).0;
    let text: String = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|ch| matches!(ch, '\n' | '\t') || !ch.is_control())
        .collect();
    crate::redact::redact(&text).0
}

/// The start of [`readable`] `text` that a [`Failure`] keeps; none of a blank one.
fn kept_start(text: &str) -> Option<String> {
    let text = text.trim();
    let kept = &text[..text.floor_char_boundary(MAX_FAILURE_TEXT)];
    (!kept.is_empty()).then(|| kept.to_owned())
}

/// The last lines of [`readable`] output `text` that a [`Failure`] keeps; none of a blank one.
fn kept_end(text: &str) -> Option<String> {
    let text = text.trim_end();
    let lines = text
        .rmatch_indices('\n')
        .nth(MAX_OUTPUT_LINES - 1)
        .map_or(text, |(at, _)| &text[at + 1..]);
    let from = lines.ceil_char_boundary(lines.len().saturating_sub(MAX_FAILURE_TEXT));
    let kept = &lines[from..];
    (!kept.is_empty()).then(|| kept.to_owned())
}

/// One event of an attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// When it happened, in Unix milliseconds by the clock of the member that ran it.
    pub at_ms: u64,
    pub kind: EventKind,
    /// How it ended, for one that can fail: a command, a check, a tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    /// What happened, in a short redacted line.
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain: Option<crate::toolchain::Versions>,
    /// The pull request's head a failed push was made on: history once the step follows
    /// another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// What the sandbox blocked, for a failed command whose own output says so where the
    /// Copilot runtime guessed it: `text` has it in words. It stays when `failure` is dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<BlockedKind>,
    /// Why it failed, for a command that did: its fields sit on the line itself.
    #[serde(flatten)]
    pub failure: Failure,
}

impl LogLine {
    /// Keeps why its command failed (see [`Failure::cleaned`]), and says what was blocked.
    fn explain(&mut self, failure: Failure, noticed: bool) {
        let (failure, blocked) = failure.cleaned(noticed);
        self.failure = failure;
        if let Some(blocked) = blocked {
            let (kind, words) = blocked_words(&blocked);
            self.blocked = Some(kind);
            self.text = with_reason(&self.text, &words);
        }
    }
}

/// One attempt's log: of a step, or of a pull request step's round.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundLog {
    /// The pull request step's round it is an attempt of, as its member names it ("review
    /// round 1 of 3"); none for a step's own attempts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_rustc: Option<String>,
    /// The comparison made before the round, even if it ran no check or later ran
    /// unrelated checks. An empty note means the versions didn't differ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
    /// When the attempt started, by its member's clock: two runs of the same attempt (the step
    /// moved, or its member restarted) are told apart by it.
    #[serde(default)]
    pub started_ms: u64,
    /// Its newest lines, oldest first.
    #[serde(default)]
    pub lines: Vec<LogLine>,
    /// How many older lines it left out.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub left_out: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// `text` on one line without control characters, redacted, then cut to `max` characters.
/// Redacted before it is cut, so no part of a secret is kept.
fn clean(text: &str, max: usize) -> String {
    let line: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = crate::redact::redact(&line).0;
    if line.chars().count() <= max {
        return line;
    }
    format!("{}…", line.chars().take(max - 1).collect::<String>())
}

impl RoundLog {
    /// The log of a new attempt, started now.
    pub fn new(round: Option<String>, attempt: Option<u32>) -> Self {
        Self {
            round: round.map(|round| clean(&round, MAX_TEXT)),
            attempt,
            started_ms: crate::check_history::now_ms(),
            ..Self::default()
        }
    }

    /// Adds a line for an event of `kind` that happened now, ended `ok` if it can fail.
    pub fn push(&mut self, kind: EventKind, ok: Option<bool>, text: &str) {
        self.lines.push(LogLine {
            at_ms: crate::check_history::now_ms(),
            kind,
            ok,
            text: clean(text, MAX_TEXT),
            toolchain: None,
            head: None,
            blocked: None,
            failure: Failure::default(),
        });
        self.trim();
    }

    /// Adds a line for a command that failed now, and why: `noticed` if the Copilot runtime's
    /// sandbox text was already taken out of it.
    fn add_failed(&mut self, text: &str, failure: Failure, noticed: bool) {
        self.push(EventKind::Command, Some(false), text);
        if let Some(line) = self.lines.last_mut() {
            line.explain(failure, noticed);
        }
        self.trim();
    }

    /// Keeps it within its limits: its newest [`MAX_LINES`] lines, each short and redacted, and
    /// why its commands failed ([`Failure`]). The boss does this to a log a member sent.
    pub fn cap(&mut self) {
        for line in &mut self.lines {
            let failure = std::mem::take(&mut line.failure);
            if line.kind == EventKind::Command && line.ok == Some(false) {
                line.explain(failure, false);
            } else {
                line.blocked = None;
            }
        }
        self.trim();
    }

    /// [`Self::cap`], its lines' [`Failure`]s being clean already: they are the long part, so
    /// they aren't redacted again for each line added.
    fn trim(&mut self) {
        if self.lines.len() > MAX_LINES {
            let over = self.lines.len() - MAX_LINES;
            self.lines.drain(..over);
            self.left_out += over as u64;
        }
        if let Some(round) = &mut self.round {
            *round = clean(round, MAX_TEXT);
        }
        self.ci_rustc = self
            .ci_rustc
            .take()
            .filter(|v| crate::toolchain::release(v));
        if let Some(note) = &mut self.rust_note {
            *note = clean(note, 512);
        }
        for line in &mut self.lines {
            line.text = clean(&line.text, MAX_TEXT);
            line.head = line
                .head
                .take()
                .filter(|head| crate::repo_lessons::full_commit(head));
            if let Some(tools) = &mut line.toolchain {
                tools.rustc = tools.rustc.take().filter(|v| crate::toolchain::version(v));
                tools.clippy = tools.clippy.take().filter(|v| crate::toolchain::version(v));
            }
        }
        let mut kept = 0;
        for line in self.lines.iter_mut().rev() {
            let size = line.failure.size();
            if kept + size > MAX_FAILURES {
                line.failure = Failure::default();
                // None older than it is kept either.
                kept = MAX_FAILURES;
            } else {
                kept += size;
            }
        }
    }

    /// How many events it saw, the left-out ones included.
    fn seen(&self) -> u64 {
        self.left_out + self.lines.len() as u64
    }

    /// Why its `failed` commands failed, as counts after their number: ": 1 missing permission,
    /// 2 ordinary failures". A missing permission comes first, as its owner can give it. Empty
    /// when the sandbox blocked none of them, as in a log without kinds (#4915).
    fn failed_reasons(&self, failed: usize) -> String {
        let blocked = |kind: BlockedKind| {
            let failed = |l: &&LogLine| l.kind == EventKind::Command && l.ok == Some(false);
            let lines = self.lines.iter().filter(failed);
            lines.filter(|l| l.blocked == Some(kind)).count()
        };
        let mut reasons = vec![
            (
                blocked(BlockedKind::Path),
                "missing permission",
                "missing permissions",
            ),
            (blocked(BlockedKind::Network), "no network", "no network"),
            (
                blocked(BlockedKind::Socket),
                "blocked socket",
                "blocked sockets",
            ),
            (blocked(BlockedKind::Other), "other block", "other blocks"),
        ];
        let known: usize = reasons.iter().map(|(n, ..)| n).sum();
        if known == 0 {
            return String::new();
        }
        reasons.push((failed - known, "ordinary failure", "ordinary failures"));
        let counts: Vec<String> = reasons
            .into_iter()
            .filter(|(n, ..)| *n > 0)
            .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
            .collect();
        format!(": {}", counts.join(", "))
    }

    /// What it did, in a line: "4 edits, 3 commands (2 failed: 1 missing permission, 1 ordinary
    /// failure), 2 checks (all passed), committed; 12 earlier lines left out".
    pub fn summary(&self) -> String {
        let count = |kind: EventKind| self.lines.iter().filter(move |l| l.kind == kind);
        let mut parts = Vec::new();
        let mut counted = |kind: EventKind, one: &str, many: &str| {
            let n = count(kind).count();
            if n == 0 {
                return;
            }
            let failed = count(kind).filter(|l| l.ok == Some(false)).count();
            let mut part = format!("{n} {}", if n == 1 { one } else { many });
            if failed > 0 && kind != EventKind::Tool {
                let reasons = match kind {
                    EventKind::Command => self.failed_reasons(failed),
                    _ => String::new(),
                };
                part += &format!(" ({failed} failed{reasons})");
            } else if count(kind).any(|l| l.ok == Some(true)) && kind == EventKind::Check {
                part += if n == 1 { " (passed)" } else { " (all passed)" };
            }
            parts.push(part);
        };
        counted(EventKind::Edit, "edit", "edits");
        counted(EventKind::Command, "command", "commands");
        counted(EventKind::Check, "check", "checks");
        counted(EventKind::Tool, "tool problem", "tool problems");
        if count(EventKind::Commit).next().is_some() {
            parts.push("committed".to_owned());
        }
        if count(EventKind::Placement).next().is_some() {
            parts.push("assigned".to_owned());
        }
        if count(EventKind::Push).any(|line| line.ok == Some(false)) {
            parts.push("push failed".to_owned());
        }
        if count(EventKind::Push).any(|line| line.ok != Some(false)) {
            parts.push("pushed".to_owned());
        }
        let mut summary = if parts.is_empty() {
            "nothing logged yet".to_owned()
        } else {
            parts.join(", ")
        };
        if self.left_out > 0 {
            summary += &format!(
                "; {} earlier line{} left out",
                self.left_out,
                if self.left_out == 1 { "" } else { "s" }
            );
        }
        summary
    }
}

/// The log of the attempt a member runs now, shared by what logs its events: the model's
/// activity, the checks, the commit and the push.
#[derive(Debug, Clone, Default)]
pub struct AttemptLog(Arc<Mutex<RoundLog>>);

impl AttemptLog {
    pub(crate) fn set_ci_rustc(&self, version: &str, note: &str) {
        let mut log = self.0.lock().unwrap();
        log.ci_rustc = Some(version.to_owned());
        log.rust_note = Some(clean(note, 512));
    }

    pub(crate) fn check(&self, result: &crate::evidence::CheckResult, how: &str) {
        let mut log = self.0.lock().unwrap();
        let mut text = format!("check {} {how}", result.name);
        if let Some(note) = crate::changed_tests::unmapped_note(result) {
            text.push_str("; ");
            text.push_str(note);
        }
        log.push(EventKind::Check, Some(result.passed), &text);
        if let Some(line) = log.lines.last_mut() {
            line.toolchain.clone_from(&result.toolchain);
        }
    }

    /// Logs that a push on the pull request's head `head` failed, saying `why`.
    pub(crate) fn failed_push(&self, head: &str, why: &str) {
        let mut log = self.0.lock().unwrap();
        log.push(EventKind::Push, Some(false), why);
        if let Some(line) = log.lines.last_mut() {
            line.head = Some(head.to_owned());
        }
    }

    /// The log of a new attempt, of the pull request step's `round` if it is one.
    pub fn new(round: Option<String>, attempt: Option<u32>) -> Self {
        Self(Arc::new(Mutex::new(RoundLog::new(round, attempt))))
    }

    /// Logs an event of `kind` that happened now (see [`RoundLog::push`]).
    pub fn push(&self, kind: EventKind, ok: Option<bool>, text: &str) {
        self.0.lock().unwrap().push(kind, ok, text);
    }

    /// Logs that a command failed now, as `text` says, and why (#4447): `noticed` if the Copilot
    /// runtime's sandbox text was already taken out of it (#4915).
    pub(crate) fn failed_command(&self, text: &str, failure: Failure, noticed: bool) {
        self.0.lock().unwrap().add_failed(text, failure, noticed);
    }

    /// Logs that the machine slept, for `total` since the attempt's first start (#4360).
    /// Sleeps with nothing logged between them share a line, so a machine that dozes on and
    /// off doesn't push the older lines out.
    pub(crate) fn slept(&self, total: Duration) {
        const SLEPT: &str = "the machine slept, for";
        let total = u64::try_from(total.as_millis()).unwrap_or(u64::MAX);
        let mut log = self.0.lock().unwrap();
        log.lines.pop_if(|last| last.text.starts_with(SLEPT));
        log.push(
            EventKind::Other,
            None,
            &format!("{SLEPT} {} so far", crate::check_history::span(total)),
        );
    }

    /// The log as it is now.
    pub fn snapshot(&self) -> RoundLog {
        self.0.lock().unwrap().clone()
    }
}

/// An attempt's log as the boss keeps it, with the member that ran it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptRound {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    pub log: RoundLog,
}

/// A step's attempt logs, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepLog {
    #[serde(default)]
    pub rounds: Vec<KeptRound>,
    /// How many older attempt logs it left out.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rounds_left_out: u64,
    /// The pull request's head the step last said it follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

/// What `runs/<run>/activity.json` keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityFile {
    pub run: String,
    #[serde(default)]
    pub steps: BTreeMap<String, StepLog>,
}

impl ActivityFile {
    /// Where run `run` of `runs_dir` keeps its steps' logs.
    pub fn path(runs_dir: &Path, run: &str) -> PathBuf {
        runs_dir.join(run).join(FILE)
    }

    /// Run `run`'s logs in `runs_dir`: none when it has none, or they can't be read.
    pub fn load(runs_dir: &Path, run: &str) -> Option<Self> {
        crate::profile::validate_name(run).ok()?;
        let bytes = std::fs::read(Self::path(runs_dir, run)).ok()?;
        let mut file: Self = serde_json::from_slice(&bytes).ok()?;
        let rounds = file.steps.values_mut().flat_map(|step| &mut step.rounds);
        for line in rounds.flat_map(|kept| &mut kept.log.lines) {
            if line.failure.has_notice() {
                let failure = std::mem::take(&mut line.failure);
                line.explain(failure, false);
            }
        }
        Some(file)
    }
}

/// One attempt's log on a step's card.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_rustc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    pub started_ms: u64,
    /// What it did, in a line (see [`RoundLog::summary`]).
    pub summary: String,
    /// How many older lines it left out.
    #[serde(default)]
    pub left_out: u64,
    pub lines: Vec<LogLine>,
}

/// What a step's card shows of its activity log: its newest [`LATEST`] events, newest last,
/// and the whole log by round and attempt, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityView {
    pub latest: Vec<LogLine>,
    pub rounds: Vec<RoundView>,
    /// How many older attempt logs were left out.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rounds_left_out: u64,
    /// See [`StepLog::head`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

impl StepLog {
    /// Takes in `log`, which `peer` just sent: it replaces the one of the same attempt, unless
    /// that one has seen more. Whether it changed anything.
    fn saw(&mut self, peer: Option<&str>, mut log: RoundLog) -> bool {
        log.cap();
        let peer = peer.map(str::to_owned);
        let same = self.rounds.iter_mut().find(|kept| {
            kept.peer == peer
                && kept.log.round == log.round
                && kept.log.attempt == log.attempt
                && kept.log.started_ms == log.started_ms
        });
        match same {
            Some(kept) if kept.log == log || kept.log.seen() > log.seen() => false,
            Some(kept) => {
                kept.log = log;
                true
            }
            None => {
                self.rounds.push(KeptRound { peer, log });
                if self.rounds.len() > MAX_ROUNDS {
                    let over = self.rounds.len() - MAX_ROUNDS;
                    self.rounds.drain(..over);
                    self.rounds_left_out += over as u64;
                }
                true
            }
        }
    }

    /// What its step's card shows.
    pub fn view(&self) -> ActivityView {
        let mut latest: Vec<LogLine> = self
            .rounds
            .iter()
            .flat_map(|kept| kept.log.lines.iter().cloned())
            .collect();
        latest.sort_by_key(|line| line.at_ms);
        let latest = latest.split_off(latest.len().saturating_sub(LATEST));
        ActivityView {
            latest,
            rounds: self
                .rounds
                .iter()
                .map(|kept| RoundView {
                    round: kept.log.round.clone(),
                    ci_rustc: kept.log.ci_rustc.clone(),
                    rust_note: kept.log.rust_note.clone(),
                    attempt: kept.log.attempt,
                    peer: kept.peer.clone(),
                    started_ms: kept.log.started_ms,
                    summary: kept.log.summary(),
                    left_out: kept.log.left_out,
                    lines: kept.log.lines.clone(),
                })
                .collect(),
            rounds_left_out: self.rounds_left_out,
            head: self.head.clone(),
        }
    }
}

struct Kept {
    file: ActivityFile,
    path: PathBuf,
    /// Why it was last not written, said once.
    failed: Option<String>,
}

impl Kept {
    /// Writes the logs beside the run's record.
    fn write(&mut self) {
        let written = serde_json::to_vec(&self.file)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| crate::store::write_atomic(&self.path, &bytes));
        match written {
            Ok(()) => self.failed = None,
            Err(error) => {
                let said = format!("{error:#}");
                if self.failed.as_deref() != Some(said.as_str()) {
                    eprintln!("run {}'s activity log isn't kept: {said}", self.file.run);
                }
                self.failed = Some(said);
            }
        }
    }
}

/// A run's steps' activity logs, kept beside its record as they come in (see the module's
/// doc). The default keeps nothing: a run that isn't saved has none.
#[derive(Clone, Default)]
pub struct RunActivity(Option<Arc<Mutex<Kept>>>);

impl std::fmt::Debug for RunActivity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "RunActivity"
        } else {
            "RunActivity(none)"
        })
    }
}

impl RunActivity {
    /// The logs of run `run`, kept in `runs_dir`: the ones it has there already when it goes
    /// on after its agent restarted, else, for a run that resumes run `resumes`, that run's,
    /// else none yet.
    pub fn open(runs_dir: &Path, run: &str, resumes: Option<&str>) -> Self {
        if crate::profile::validate_name(run).is_err() {
            return Self::default();
        }
        let own = ActivityFile::load(runs_dir, run).filter(|file| file.run == run);
        let inherited = match own {
            Some(_) => None,
            None => resumes.and_then(|earlier| ActivityFile::load(runs_dir, earlier)),
        };
        let carried = inherited.is_some();
        let file = own
            .or(inherited)
            .map(|file| ActivityFile {
                run: run.to_owned(),
                ..file
            })
            .unwrap_or_else(|| ActivityFile {
                run: run.to_owned(),
                steps: BTreeMap::new(),
            });
        let mut kept = Kept {
            file,
            path: ActivityFile::path(runs_dir, run),
            failed: None,
        };
        // The logs it carries on are kept as its own at once: a run that resumes it takes them
        // up even when it logs nothing more.
        if carried {
            kept.write();
        }
        Self(Some(Arc::new(Mutex::new(kept))))
    }

    /// Takes in the log of an attempt of step `step` that `peer` sent, and keeps it.
    pub fn saw(&self, step: &str, peer: Option<&str>, log: RoundLog) {
        let Some(kept) = &self.0 else {
            return;
        };
        let mut kept = kept.lock().unwrap();
        let changed = kept
            .file
            .steps
            .entry(step.to_owned())
            .or_default()
            .saw(peer, log);
        // A log that changes nothing is written again while the last write failed: what it
        // took in before isn't kept yet.
        if changed || kept.failed.is_some() {
            kept.write();
        }
    }

    /// Keeps `head`, the pull request's head step `step` says it follows.
    fn follows(&self, step: &str, head: &str) {
        let Some(kept) = &self.0 else {
            return;
        };
        if !crate::repo_lessons::full_commit(head) {
            return;
        }
        let mut kept = kept.lock().unwrap();
        let log = kept.file.steps.entry(step.to_owned()).or_default();
        if log.head.as_deref() != Some(head) {
            log.head = Some(head.to_owned());
            kept.write();
        }
    }

    /// `report`, keeping first the activity log in what `peer`, which runs step `step`, reports
    /// of it, with `peer`, and leaving it out of what goes on: kept as it comes, even when the
    /// run takes in the step's end before its last progress. What `peer` sent only to carry its
    /// log goes no further. The pull request's head it follows is kept too.
    pub(crate) fn keeping<F>(
        &self,
        step: &str,
        peer: &str,
        mut report: F,
    ) -> impl FnMut(crate::protocol::Progress) + use<F>
    where
        F: FnMut(crate::protocol::Progress),
    {
        let (activity, step, peer) = (self.clone(), step.to_owned(), peer.to_owned());
        move |mut progress| {
            if let Some(log) = progress.log.take() {
                activity.saw(&step, Some(&peer), *log);
            }
            if let Some(head) = &progress.head {
                activity.follows(&step, head);
            }
            if !progress.log_only {
                report(progress);
            }
        }
    }

    /// What step `step`'s card shows of its log; none before it logged anything.
    pub fn view(&self, step: &str) -> Option<ActivityView> {
        let kept = self.0.as_ref()?.lock().unwrap();
        let log = kept.file.steps.get(step)?;
        (!log.rounds.is_empty()).then(|| log.view())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Phase, Progress};

    fn logged(text: &str) -> RoundLog {
        let mut log = RoundLog::new(None, Some(1));
        log.push(EventKind::Check, Some(false), text);
        log
    }

    fn texts(activity: &RunActivity, step: &str) -> Vec<(Option<String>, String)> {
        let view = activity
            .view(step)
            .map(|view| view.rounds)
            .unwrap_or_default();
        view.into_iter()
            .flat_map(|round| {
                let peer = round.peer;
                round.lines.into_iter().map(move |l| (peer.clone(), l.text))
            })
            .collect()
    }

    /// Issue #2783: a step's member's report keeps its attempt's log, with that member, as it
    /// comes, and goes on without it: the run may take in the step's end first.
    #[test]
    fn a_delegations_report_keeps_its_attempts_log_with_its_peer_as_it_comes() {
        let runs = tempfile::tempdir().unwrap();
        let activity = RunActivity::open(runs.path(), "run-1", None);
        let mut passed = Vec::new();
        let mut report = activity.keeping("build", "worker", |progress: Progress| {
            passed.push(progress.log.is_some());
        });
        report(Progress {
            log: Some(Box::new(logged("check test failed"))),
            ..Progress::new(Phase::Checking, "checking")
        });
        drop(report);
        assert_eq!(passed, [false]);
        let want = [(Some("worker".to_owned()), "check test failed".to_owned())];
        assert_eq!(texts(&activity, "build"), want);
        let reopened = RunActivity::open(runs.path(), "run-1", None);
        assert_eq!(texts(&reopened, "build"), want);
    }

    /// A failed push keeps the head it was made on, and the step the head it follows, also once
    /// its worker logs nothing more and the boss restarted.
    #[test]
    fn a_failed_push_and_its_step_keep_their_heads() {
        let runs = tempfile::tempdir().unwrap();
        let activity = RunActivity::open(runs.path(), "run-1", None);
        let (old, new) = ("a".repeat(40), "b".repeat(40));
        let log = AttemptLog::new(Some("review round 1 of 3".into()), Some(1));
        log.failed_push(&old, "git push failed: rejected");
        let mut report = activity.keeping("ship", "worker", |_: Progress| {});
        for (head, log) in [(&old, Some(Box::new(log.snapshot()))), (&new, None)] {
            report(Progress {
                log,
                head: Some(head.as_str().into()),
                ..Progress::new(Phase::PullRequest, "following")
            });
        }
        drop(report);
        let view = RunActivity::open(runs.path(), "run-1", None)
            .view("ship")
            .unwrap();
        assert_eq!(view.latest[0].head.as_ref(), Some(&old));
        assert_eq!(view.head, Some(new));
    }

    /// Issue #2783: a run that resumes another keeps the logs it took up as its own at once,
    /// so a run that resumes it in turn has them even when it logged nothing.
    #[test]
    fn a_resumed_runs_logs_are_kept_under_it_before_it_logs_anything() {
        let runs = tempfile::tempdir().unwrap();
        RunActivity::open(runs.path(), "run-1", None).saw(
            "build",
            Some("worker"),
            logged("check test failed"),
        );
        RunActivity::open(runs.path(), "run-2", Some("run-1"));
        let third = RunActivity::open(runs.path(), "run-3", Some("run-2"));
        assert_eq!(
            texts(&third, "build"),
            [(Some("worker".to_owned()), "check test failed".to_owned())]
        );
    }

    fn failed(failure: Failure) -> RoundLog {
        let mut log = RoundLog::new(None, Some(1));
        log.add_failed("ran `x`: failed", failure, false);
        log
    }

    fn ran(output: String) -> Failure {
        Failure {
            command: Some("x".into()),
            exit_code: Some(1),
            output: Some(output),
            error: None,
        }
    }

    fn refused(command: String, error: String) -> Failure {
        Failure {
            command: Some(command),
            error: Some(error),
            ..Failure::default()
        }
    }

    /// Issue #4447: a failed command's output over 4 KB keeps its end, its command and error
    /// their start, cut between characters.
    #[test]
    fn a_failed_commands_long_texts_are_cut_to_4_kb_between_characters() {
        let line = format!("{}the end", "0123456789".repeat(1000));
        let log = failed(ran(line.clone()));
        let output = log.lines[0].failure.output.as_deref().unwrap();
        assert_eq!(output, &line[line.len() - MAX_FAILURE_TEXT..]);

        // Three bytes each, so 4,096 bytes fall inside one.
        let wide = "€".repeat(2000);
        let fits = "€".repeat(MAX_FAILURE_TEXT / 3);
        let log = failed(ran(wide.clone()));
        assert_eq!(log.lines[0].failure.output.as_ref(), Some(&fits));
        let log = failed(refused(wide.clone(), wide));
        assert_eq!(log.lines[0].failure, refused(fits.clone(), fits));
    }

    /// Issue #4447: a secret in a failed command, its error or its output is redacted before the
    /// cut, so no part of one across a cut is kept, nor one that a color code comes right
    /// before or only a control character ends. The boss does the same to what a member sent.
    #[test]
    fn a_failed_commands_secrets_are_redacted_before_its_texts_are_cut() {
        let secret = format!("ghp_{}", "a1B2".repeat(10));
        let start = format!("{} {secret} rest", "x".repeat(MAX_FAILURE_TEXT - 20));
        let end = format!("start {secret} {}", "y".repeat(MAX_FAILURE_TEXT - 20));
        let key = format!(
            "-----BEGIN RSA PRIVATE KEY-----\n{}-----END RSA PRIVATE KEY-----\nfailed",
            "a1B2a1B2\n".repeat(40)
        );
        let colored = format!("token \u{1b}[33m{secret}\u{1b}[0m\n");
        let environ = format!("NPM_TOKEN=npm_{}\0PATH=/bin", "a1B2".repeat(9));
        for failure in [
            refused(format!("echo {secret}"), format!("bad {secret}")),
            refused(start.clone(), start),
            ran(format!("token {secret}")),
            ran(colored.clone()),
            ran(end),
            ran(key),
            ran(environ),
        ] {
            let mut sent = failed(Failure::default());
            sent.lines[0].failure = failure.clone();
            sent.cap();
            for log in [failed(failure), sent] {
                let kept = serde_json::to_string(&log.lines[0]).unwrap();
                assert!(!kept.contains("a1B2"), "{kept}");
                assert!(!kept.contains("ghp_"), "{kept}");
            }
        }
        assert_eq!(
            failed(ran(colored)).lines[0].failure.output.as_deref(),
            Some("token [REDACTED:github-token]")
        );
    }

    /// Issue #4447: what an attempt's failed commands keep is bounded in all, by the member and
    /// by the boss. The newest keep it, as they say how the attempt ended; the older ones keep
    /// only what they had before.
    #[test]
    fn an_attempts_newest_failed_commands_keep_at_most_32_kb_in_all_and_older_ones_their_lines() {
        let full = || refused("c".repeat(MAX_FAILURE_TEXT), "e".repeat(MAX_FAILURE_TEXT));
        let mut log = RoundLog::new(None, Some(1));
        for _ in 0..6 {
            log.add_failed("ran `x`: failed", full(), false);
        }
        let check = |log: &RoundLog| {
            let sizes: Vec<usize> = log.lines.iter().map(|l| l.failure.size()).collect();
            let each = 2 * MAX_FAILURE_TEXT;
            assert_eq!(sizes, [0, 0, each, each, each, each]);
            assert_eq!(sizes.iter().sum::<usize>(), 32 * 1024);
            let mut oldest = serde_json::to_value(&log.lines[0]).unwrap();
            oldest.as_object_mut().unwrap().remove("at_ms");
            let plain = serde_json::json!({
                "kind": "command", "ok": false, "text": "ran `x`: failed",
            });
            assert_eq!(oldest, plain);
        };
        check(&log);
        // A member that sends more than its share.
        for line in &mut log.lines {
            line.failure = full();
        }
        let mut step = StepLog::default();
        assert!(step.saw(Some("worker"), log));
        check(&step.rounds[0].log);
        let again = step.rounds[0].log.clone();
        assert!(!step.saw(Some("worker"), again));
    }

    /// Issue #4447: a line of an older member, without the new fields, reads and shows as it
    /// did; an older boss reads a line that has them; and only a failed command's line has them.
    #[test]
    fn a_line_without_why_it_failed_reads_as_before_and_an_older_boss_reads_one_with_it() {
        #[derive(Deserialize)]
        struct OlderLine {
            at_ms: u64,
            kind: EventKind,
            ok: Option<bool>,
            text: String,
        }
        let older = serde_json::json!({
            "started_ms": 5,
            "lines": [{ "at_ms": 7, "kind": "command", "ok": false, "text": "ran `x`: failed" }],
        });
        let mut step = StepLog::default();
        step.saw(None, serde_json::from_value(older.clone()).unwrap());
        let view = serde_json::to_value(step.view()).unwrap();
        assert_eq!(view["latest"], older["lines"]);

        let mut log = failed(ran("no such file".into()));
        let line = serde_json::to_string(&log.lines[0]).unwrap();
        assert!(line.contains("no such file"), "{line}");
        let read: OlderLine = serde_json::from_str(&line).unwrap();
        assert_eq!(
            (read.at_ms, read.kind, read.ok, read.text.as_str()),
            (
                log.lines[0].at_ms,
                EventKind::Command,
                Some(false),
                "ran `x`: failed"
            )
        );

        log.lines[0].kind = EventKind::Tool;
        log.cap();
        assert_eq!(log.lines[0].failure, Failure::default());
    }

    fn told_as_blocked(own: &str) -> String {
        format!("{own}\n{}: ask your admin.", sandbox_notice::FIRST_WORDS)
    }

    /// Issue #4915: a line of an older member, or of an older record, that still has the Copilot
    /// runtime's text shows without it and with the reason, once; its kind stays when what its
    /// command printed is dropped.
    #[test]
    fn an_older_line_with_the_runtimes_text_shows_its_reason_and_keeps_its_kind() {
        let runs = tempfile::tempdir().unwrap();
        let mut older = failed(Failure::default());
        older.lines[0].failure = ran(told_as_blocked("cat: /etc/x: Permission denied"));
        let check = |line: &LogLine| {
            assert_eq!(
                line.text,
                "ran `x`: failed. The sandbox blocks this path: /etc/x"
            );
            assert_eq!(line.blocked, Some(BlockedKind::Path));
        };
        let file = ActivityFile {
            run: "run-1".into(),
            steps: BTreeMap::from([(
                "build".into(),
                StepLog {
                    rounds: vec![KeptRound {
                        peer: None,
                        log: older.clone(),
                    }],
                    ..StepLog::default()
                },
            )]),
        };
        let path = ActivityFile::path(runs.path(), "run-1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_vec(&file).unwrap()).unwrap();
        let view = RunActivity::open(runs.path(), "run-1", None).view("build");
        let mut step = StepLog::default();
        step.saw(Some("worker"), older);
        for line in [&view.unwrap().latest[0], &step.rounds[0].log.lines[0]] {
            check(line);
            let output = line.failure.output.as_deref();
            assert_eq!(output, Some("cat: /etc/x: Permission denied"));
        }

        let mut log = step.rounds.remove(0).log;
        for _ in 0..5 {
            let text = || "e".repeat(MAX_FAILURE_TEXT);
            log.add_failed("ran `y`: failed", refused(text(), text()), false);
        }
        log.cap();
        assert_eq!(log.lines[0].failure, Failure::default());
        check(&log.lines[0]);
    }

    /// Issue #4915: a host or path of an output is redacted and cut as the rest of the line, which
    /// still says how its command ended; a kind a newer member reports reads as another one.
    #[test]
    fn a_blocked_path_is_redacted_and_cut_and_a_newer_kind_still_reads() {
        let secret = format!("ghp_{}", "a1B2".repeat(10));
        let row = |own: &str, text: &str| {
            let mut log = RoundLog::new(None, Some(1));
            log.add_failed(text, ran(told_as_blocked(own)), false);
            log.lines.remove(0)
        };
        let line = row(
            &format!("cat: /x/{secret}: Permission denied"),
            "ran `x`: failed",
        );
        let kept = serde_json::to_string(&line).unwrap();
        assert!(!kept.contains("a1B2"), "{kept}");
        assert!(line.text.contains("this path: /x/[REDACTED"), "{kept}");

        let long = format!("cat: /{}: Permission denied", "é".repeat(300));
        let text = format!("ran `{}`: failed (exit code 1)", "c".repeat(100));
        let line = row(&long, &text).text;
        assert_eq!(line.chars().count(), MAX_TEXT);
        assert!(
            line.contains("c…`: failed (exit code 1). The sandbox blocks this path: /é"),
            "{line}"
        );
        assert!(line.ends_with("é…"), "{line}");

        let newer = serde_json::json!({
            "at_ms": 7, "kind": "command", "ok": false, "text": "ran `x`: failed",
            "blocked": "clipboard",
        });
        let read: LogLine = serde_json::from_value(newer).unwrap();
        assert_eq!(read.blocked, Some(BlockedKind::Other));
    }

    /// Issue #4915: an attempt's count of failed commands tells their reasons apart, a missing
    /// permission first, whatever order they failed in. An older record's line without a kind
    /// counts as an ordinary failure, and a log with no other failures reads as before.
    #[test]
    fn an_attempts_failed_commands_are_counted_by_reason_with_a_missing_permission_first() {
        let older = || -> LogLine {
            serde_json::from_value(serde_json::json!({
                "at_ms": 7, "kind": "command", "ok": false, "text": "ran `x`: failed",
            }))
            .unwrap()
        };
        let shown = |log: &RoundLog| {
            let mut step = StepLog::default();
            step.saw(Some("worker"), log.clone());
            step.view().rounds.remove(0).summary
        };
        let mut log = RoundLog::new(None, Some(1));
        log.lines.push(older());
        assert_eq!(shown(&log), "1 command (1 failed)");

        log.push(EventKind::Command, Some(true), "ran `y`: ok");
        for own in [
            "error: test failed",
            "listen EACCES: permission denied 127.0.0.1:8080",
            "curl: (6) Could not resolve host: example.com",
            "cat: /etc/x: Permission denied",
        ] {
            log.add_failed("ran `x`: failed", ran(told_as_blocked(own)), false);
        }
        let kinds: Vec<_> = log.lines.iter().map(|line| line.blocked).collect();
        assert_eq!(
            kinds,
            [
                None,
                None,
                None,
                Some(BlockedKind::Socket),
                Some(BlockedKind::Network),
                Some(BlockedKind::Path),
            ]
        );
        assert_eq!(
            shown(&log),
            "6 commands (5 failed: 1 missing permission, 1 no network, 1 blocked socket, \
             2 ordinary failures)"
        );

        // A kind that a newer member reports is no ordinary failure.
        let mut newer = older();
        newer.blocked = Some(BlockedKind::Other);
        log.lines = vec![newer];
        assert_eq!(shown(&log), "1 command (1 failed: 1 other block)");
    }

    /// Issue #2783: a log its run couldn't write is written once the same log comes again.
    #[test]
    fn a_log_not_written_is_written_when_it_comes_again() {
        let runs = tempfile::tempdir().unwrap();
        let blocked = runs.path().join("run-1");
        std::fs::write(&blocked, "a file where the run's folder goes").unwrap();
        let activity = RunActivity::open(runs.path(), "run-1", None);
        let log = logged("check test failed");
        activity.saw("build", Some("worker"), log.clone());
        assert!(ActivityFile::load(runs.path(), "run-1").is_none());
        std::fs::remove_file(&blocked).unwrap();
        activity.saw("build", Some("worker"), log);
        let kept = RunActivity::open(runs.path(), "run-1", None);
        assert_eq!(
            texts(&kept, "build"),
            [(Some("worker".to_owned()), "check test failed".to_owned())]
        );
    }
}
