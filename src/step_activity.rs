//! A plan step's activity log (#2783): one short, timestamped line for each key event of each
//! of its attempts, and of each attempt of a pull request step's rounds. A file the model
//! edited (its path, `+n/−m`), a command or test it ran and how that ended, a check that ran
//! and its result, a tool that was missing or failed, a commit made or pushed. Never a diff nor
//! any output, and redacted as the rest of the run's record is (see [`crate::redact`]).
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
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// The most lines an attempt's log keeps: the oldest go first, counted in
/// [`RoundLog::left_out`].
pub const MAX_LINES: usize = 200;
/// How many of its newest events a step's card shows at a glance.
pub const LATEST: usize = 3;
/// The most characters a line keeps.
const MAX_TEXT: usize = 160;
/// The most attempt logs the boss keeps for a step: the oldest go first.
const MAX_ROUNDS: usize = 30;
/// The file beside the run's record that keeps its steps' logs.
pub const FILE: &str = "activity.json";

/// What a line of the log is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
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
}

/// One attempt's log: of a step, or of a pull request step's round.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundLog {
    /// The pull request step's round it is an attempt of, as its member names it ("review
    /// round 1 of 3"); none for a step's own attempts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<String>,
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
        });
        self.cap();
    }

    /// Keeps it within its limits: its newest [`MAX_LINES`] lines, each short and redacted.
    /// The boss does this to a log a member sent, too.
    pub fn cap(&mut self) {
        if self.lines.len() > MAX_LINES {
            let over = self.lines.len() - MAX_LINES;
            self.lines.drain(..over);
            self.left_out += over as u64;
        }
        if let Some(round) = &mut self.round {
            *round = clean(round, MAX_TEXT);
        }
        for line in &mut self.lines {
            line.text = clean(&line.text, MAX_TEXT);
        }
    }

    /// How many events it saw, the left-out ones included.
    fn seen(&self) -> u64 {
        self.left_out + self.lines.len() as u64
    }

    /// What it did, in a line: "4 edits, 3 commands (1 failed), 2 checks (all passed),
    /// committed; 12 earlier lines left out".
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
                part += &format!(" ({failed} failed)");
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
        if count(EventKind::Push).next().is_some() {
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
    /// The log of a new attempt, of the pull request step's `round` if it is one.
    pub fn new(round: Option<String>, attempt: Option<u32>) -> Self {
        Self(Arc::new(Mutex::new(RoundLog::new(round, attempt))))
    }

    /// Logs an event of `kind` that happened now (see [`RoundLog::push`]).
    pub fn push(&self, kind: EventKind, ok: Option<bool>, text: &str) {
        self.0.lock().unwrap().push(kind, ok, text);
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
        serde_json::from_slice(&bytes).ok()
    }
}

/// One attempt's log on a step's card.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<String>,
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
                    attempt: kept.log.attempt,
                    peer: kept.peer.clone(),
                    started_ms: kept.log.started_ms,
                    summary: kept.log.summary(),
                    left_out: kept.log.left_out,
                    lines: kept.log.lines.clone(),
                })
                .collect(),
            rounds_left_out: self.rounds_left_out,
        }
    }
}

struct Kept {
    file: ActivityFile,
    path: PathBuf,
    /// Why it was last not written, said once.
    failed: Option<String>,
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
        let file = ActivityFile::load(runs_dir, run)
            .filter(|file| file.run == run)
            .or_else(|| resumes.and_then(|earlier| ActivityFile::load(runs_dir, earlier)))
            .map(|file| ActivityFile {
                run: run.to_owned(),
                ..file
            })
            .unwrap_or_else(|| ActivityFile {
                run: run.to_owned(),
                steps: BTreeMap::new(),
            });
        Self(Some(Arc::new(Mutex::new(Kept {
            file,
            path: ActivityFile::path(runs_dir, run),
            failed: None,
        }))))
    }

    /// Takes in the log of an attempt of step `step` that `peer` sent, and keeps it.
    pub fn saw(&self, step: &str, peer: Option<&str>, log: RoundLog) {
        let Some(kept) = &self.0 else {
            return;
        };
        let mut kept = kept.lock().unwrap();
        if !kept
            .file
            .steps
            .entry(step.to_owned())
            .or_default()
            .saw(peer, log)
        {
            return;
        }
        let written = serde_json::to_vec(&kept.file)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| crate::store::write_atomic(&kept.path, &bytes));
        match written {
            Ok(()) => kept.failed = None,
            Err(error) => {
                let said = format!("{error:#}");
                if kept.failed.as_deref() != Some(said.as_str()) {
                    eprintln!("run {}'s activity log isn't kept: {said}", kept.file.run);
                }
                kept.failed = Some(said);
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
