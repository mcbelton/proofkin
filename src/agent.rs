use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::poll_fn;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};

use crate::audit::{AuditEntry, AuditLog, Outcome, QuestionFailure};
use crate::authorship;
use crate::chat_context as context;
use crate::check_slots::{MACHINE_FULL, Machine, RunningTask, machine_id};
use crate::evidence::{
    CHECK_TIMEOUT, CheckComparison, CheckComparisons, CheckProgress, CheckResult, Evidence,
    EvidenceKind, GitCommit, MAX_ATTEMPTS, WORKER_CHECK_GUIDANCE, retry_prompt_with_ci,
    run_built_in_reporting, run_check_baseline, run_check_reporting, sha256_hex,
};
use crate::factory::routing::{Fallback, Route, next_fallback};
use crate::github::{GithubCredentials, Repo};
use crate::llm::{Access, ActivityReporter, Executor, LlmTask, Provider, TaskContext, Usage};
use crate::protocol::{
    ALPN, MachineInfo, Message, Origin, Phase, Progress, ResourceLimits, WaitCounts, Waiting,
    write_message,
};
use crate::pulls::ci::CiRerun;
use crate::pulls::maintenance::{MachineStop, RetryRound, RetryWait, failed_checks};
use crate::pulls::reviews::{self, Decision, MaintenanceRounds, ReviewAnswer, ReviewThread};
use crate::pulls::{
    CheckedWork, CommitStatus, Conflict, CopilotReview, FailedCheck, Opened, PullHead,
    PullRequestAsk, PullRequests, ReviewThreads, Updated,
};
use crate::shares::{DATA_SHARE, Share, ShareInfo, ShareStore, effective_access};
use crate::trust::{TrustStore, TrustedPeer};
use crate::upgrade::PeerUpdater;
use crate::worktree::{PendingMerge, Worktree, branch_part, conflicts_named, markers_named};

mod check_run;
mod lead;
mod pause;
mod peer_accounts;
mod peer_approvals;
mod peer_control;
mod peer_reviews;
mod peer_upgrade;
mod workspace;
pub use lead::LeadCall;
pub use pause::{PauseSource, PeerPaused};
pub use peer_control::describe_status as describe_control_status;
pub use peer_upgrade::{UpgradeActivity, UpgradeWait};

#[derive(Clone, Copy)]
enum PullTask<'a> {
    /// The failed check it fixes, its job's log, why its failing tests plainly fail
    /// because of the pull request's change, if they do (see [`plainly_caused`]), and the
    /// pull request's head that CI ran on.
    Ci(&'a FailedCheck, &'a str, Option<&'a str>, &'a str),
    Conflicts(&'a PendingMerge),
    /// A fix commit after the merge of the named base, whose resolution failed its checks.
    Fix(&'a str, &'a UnverifiedMerge),
    Reviews(&'a [&'a ReviewThread]),
}

/// A merge whose conflicts were resolved, but whose result needs a fix commit: its checks
/// failed, or the model changed files outside the conflicts, which the merge commit leaves out.
struct UnverifiedMerge {
    checks: Vec<CheckResult>,
    outside: Vec<String>,
}

/// What a CI-fix round did.
enum CiRound {
    /// The model's round ran, and pushed its fix if it has one.
    Fixed(Option<String>),
    /// The job failed for GitHub's reasons, so its run's failed jobs run again instead.
    Reran(CiRerun),
}

/// What a CI-fix round's work ended with, before its report.
enum CiWork {
    /// The pushed fix and the round's summary.
    Fixed(String, String),
    Reran(CiRerun),
}

/// What a pull request task's model changed, staged for its commit.
struct Staged {
    changed: bool,
    markers: Vec<crate::worktree::Markers>,
    /// Files a merge resolution changed outside its conflicts, left out of the merge commit.
    outside: Vec<String>,
}

impl PullTask<'_> {
    async fn stage(
        self,
        wt: &Worktree,
        workspace: &crate::llm::policy::Workspace,
    ) -> Result<Staged> {
        let (changed, markers, outside) = match self {
            Self::Conflicts(merge) => {
                let (markers, outside) = wt.stage_resolution(merge).await?;
                (false, markers, outside)
            }
            Self::Ci(..) | Self::Fix(..) | Self::Reviews(_) => {
                let (changed, markers) = wt.stage_pull_changes(workspace).await?;
                (changed, markers, Vec::new())
            }
        };
        Ok(Staged {
            changed,
            markers,
            outside,
        })
    }

    fn answers(self, output: &str, changed: bool) -> Result<Vec<ReviewAnswer>> {
        if matches!(self, Self::Ci(..)) && !changed {
            bail!("the model didn't change any files to fix CI");
        }
        if matches!(self, Self::Fix(..)) && !changed {
            bail!("the model didn't change any files to fix the merge");
        }
        let Self::Reviews(threads) = self else {
            return Ok(Vec::new());
        };
        let answers = reviews::answers(output, threads)?;
        let fixed = answers.iter().any(|a| a.answer == Decision::Fixed);
        match (fixed, changed) {
            (true, false) => bail!("the model said it fixed review comments but changed no files"),
            (false, true) => bail!("the model changed files but declined all review comments"),
            _ => Ok(answers),
        }
    }
}

struct VerifiedPullTask {
    tree: String,
    details: String,
    ci_reason: Option<String>,
    answers: Vec<ReviewAnswer>,
    /// A merge resolution that needs a fix commit: `tree` is the merge commit's.
    unverified: Option<UnverifiedMerge>,
    /// The trailers that say which AI agent and model made the change (#1208).
    ai: Vec<String>,
}

struct CheckBaseline<'a> {
    share: &'a Share,
    start: Option<(&'a str, &'a Path)>,
    defer_to_ci: bool,
    comparisons: &'a mut CheckComparisons,
    /// In a CI fix's round: the checks of the tests CI's log names, and why they plainly fail
    /// because of the pull request's change (see [`plainly_caused`]). The round doesn't run
    /// those without its change.
    caused: Option<(Vec<String>, String)>,
    /// The run without the change stops at a time limit from the check's recorded times on
    /// this worker (see [`baseline_limit`]), not the round's check timeout.
    limit_from_history: bool,
}

impl CheckBaseline<'_> {
    async fn compare(
        &mut self,
        worktrees_dir: &Path,
        name: &str,
        command: &str,
        timeout: Duration,
        checking: impl Fn(String),
    ) -> &CheckComparison {
        let key = (
            name.to_owned(),
            self.start.map(|(commit, _)| commit.to_owned()),
        );
        let entry = match self.comparisons.entry(key) {
            Entry::Occupied(entry) => return entry.into_mut(),
            Entry::Vacant(entry) => entry,
        };
        if let Some((_, why)) = self
            .caused
            .as_ref()
            .filter(|(names, _)| names.iter().any(|n| n == name))
        {
            return entry.insert(CheckComparison {
                fails_without_change: false,
                note: format!("{name} wasn't run without the change: {why}"),
            });
        }
        let timeout = if self.limit_from_history {
            baseline_limit(worker_check_millis(name, command), timeout)
        } else {
            timeout
        };
        let checked = async {
            let (commit, prefix) = self.start.context("no Git starting commit")?;
            let comparison = format!("checking whether {name} fails without the change");
            checking(comparison.clone());
            let root = worktrees_dir.join(&self.share.name);
            let wt = Worktree::for_check(&self.share.path, &root, commit).await?;
            let dir = wt.path.join(prefix);
            let report = |state| match state {
                CheckProgress::Waiting(n) => checking(format!(
                    "{comparison}; {}",
                    crate::check_slots::waiting_text(n)
                )),
                CheckProgress::Held(why) => checking(format!("{comparison}; {why}")),
                _ => checking(comparison.clone()),
            };
            Ok::<_, anyhow::Error>(run_check_baseline(name, command, &dir, timeout, report).await)
        }
        .await;
        let (fails_without_change, note) = match checked {
            Ok(check) if check.passed => (
                false,
                format!("{name} passes on this worker without the change"),
            ),
            Ok(check) if self.limit_from_history && check.exit_code.is_none() => (
                false,
                format!(
                    "could not check whether {name} fails without the change: it didn't finish \
                     in {}, the limit its recorded times on this worker give",
                    crate::check_history::span(u64::try_from(timeout.as_millis()).unwrap_or(0))
                ),
            ),
            Ok(check) => {
                let ci = if self.defer_to_ci {
                    "; the pull request's CI checks it"
                } else {
                    ""
                };
                (
                    true,
                    format!(
                        "{name} fails on this worker without the change too: {}{ci}",
                        check.output
                    ),
                )
            }
            Err(error) => {
                let why = crate::redact::redact(&format!("{error:#}")).0;
                let why = crate::runs::one_line(&why);
                (
                    false,
                    format!("could not check whether {name} fails without the change: {why}"),
                )
            }
        };
        entry.insert(CheckComparison {
            fails_without_change,
            note,
        })
    }
}

enum ReviewPoll {
    NoChange,
    NeedsPerson,
    Pushed(String),
    RefreshHead,
}

fn pull_request_progress(opened: &Opened, note: &str) -> Progress {
    Progress::new(
        Phase::PullRequest,
        format!("pull request #{}: {note} ({})", opened.number, opened.url),
    )
}

/// A pull request step waiting for `waiting`, outside this agent: no model or check runs.
fn pull_request_wait(opened: &Opened, note: &str, waiting: Waiting) -> Progress {
    Progress {
        waiting: Some(waiting),
        ..pull_request_progress(opened, note)
    }
}

/// The wait after a maintenance round pushed `commit` (`what` it was): for its checks.
fn pushed_wait(commit: &str, what: &str) -> String {
    let short: String = commit.chars().take(7).collect();
    format!("waiting for GitHub checks on `{short}` ({what})")
}

/// GitHub's merge wait `why` and its kind. A wait for checks names the head they run on
/// and, when a maintenance round here `pushed` that head, what the round was. Conflicts and
/// a branch behind its base need a person: the step doesn't update either then.
fn merge_wait_on(why: &str, head: &str, pushed: Option<&(String, String)>) -> (String, Waiting) {
    let kind = match why {
        "merge conflicts to be resolved" | "the branch to be brought up to date" => Waiting::Person,
        _ => Waiting::Github,
    };
    if !why.contains("checks") {
        return (why.to_owned(), kind);
    }
    let short: String = head.chars().take(7).collect();
    let why = match pushed.filter(|(commit, _)| commit == head) {
        Some((_, what)) => format!("{why} on `{short}` ({what})"),
        None => format!("{why} on `{short}`"),
    };
    (why, kind)
}

fn pull_work_basis(
    original: &str,
    head: &str,
    pushed: Option<&str>,
    merger: Option<&str>,
) -> String {
    let mut basis = format!("Based on commit `{head}`.");
    if let Some(commit) = pushed {
        basis += &format!(" Pushed commit `{commit}`.");
    }
    if head != original || pushed.is_some() {
        basis += &format!(
            concat!(
                " The signed work is the earlier commit `{}`. Later commits came after the ",
                "sign-offs and are not covered by them. {}"
            ),
            original,
            reviews::who_merges(merger)
        );
    }
    basis
}

/// A pull request round's failure when its model ended without finishing.
const MODEL_UNFINISHED: &str = "the model didn't finish";

/// A merge or its resolution changed files other than the conflicts, which a conflict
/// round may not change.
#[derive(Debug)]
struct OutsideConflicts {
    /// The model's resolution, not the merge itself, changed them.
    resolution: bool,
    files: Vec<String>,
}

impl std::fmt::Display for OutsideConflicts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = if self.resolution {
            "the merge resolution"
        } else {
            "the merge"
        };
        write!(
            f,
            "{what} changed files other than the conflicts: {}",
            conflicts_named(&self.files)
        )
    }
}

impl std::error::Error for OutsideConflicts {}

/// Why a conflict round left its conflicts to a person, as a sentence, redacted and cut, and
/// whether another round can help: it can when the model failed or the machine stopped it.
fn conflict_round_why(error: &anyhow::Error, model_failed: bool) -> (String, bool) {
    if let Some(outside) = error.downcast_ref::<OutsideConflicts>() {
        let who = if outside.resolution {
            "The model's resolution"
        } else {
            "The merge"
        };
        let named = crate::plan::cut_text(&conflicts_named(&outside.files), 300);
        let why = format!("{who} also changed {named}, which a conflict round may not change.");
        return (crate::redact::redact(&why).0, false);
    }
    let reason = crate::redact::redact(&format!("{error:#}")).0;
    let reason = crate::plan::cut_text(&crate::runs::one_line(&reason), 300);
    let reason = reason.trim_end_matches('.');
    let stopped = error.is::<MachineStop>();
    let why = if model_failed && !stopped {
        format!("The round gave up because the model didn't finish: {reason}.")
    } else {
        format!("The round gave up because {reason}.")
    };
    (why, stopped || model_failed)
}

/// The folder's check `name` that formats or lints Rust code and runs no tests: it is named
/// `fmt` or `clippy`, or each part of its `command` runs `cargo fmt` or `cargo clippy`.
fn lints_only(name: &str, command: &str) -> bool {
    matches!(name, "fmt" | "clippy")
        || command.split("&&").all(|part| {
            let mut words = part.split_whitespace();
            words.next() == Some("cargo")
                && matches!(
                    words.find(|word| !word.starts_with('+')),
                    Some("fmt" | "clippy")
                )
        })
}

/// The checks a merge round (a conflict round, and the fix commit after its merge) runs, and
/// those it leaves to the pull request's CI (issue #1319). When its checks include the
/// folder's lint checks ([`lints_only`]), it runs only those, the built-in checks that run
/// no tests and the folder's pull request checks, which every round runs, and pushes once
/// they accept the merge: CI judges the rest, as it judges a CI fix (#1301). It never runs
/// `changed`: a merge's changes are its base's.
fn merge_round_checks(names: Vec<String>, share: &Share) -> (Vec<String>, Vec<String>) {
    let lints = |name: &str| {
        share
            .checks
            .get(name)
            .is_some_and(|command| lints_only(name, command))
    };
    let linted = names.iter().any(|name| lints(name));
    names.into_iter().partition(|name| {
        name != crate::spec::CHANGED
            && (!linted
                || lints(name)
                || crate::spec::is_built_in(name)
                || share.pull_request_checks.contains(name))
    })
}

/// What a merge round's model is told of its checks when it leaves some to the pull request's
/// CI (see [`merge_round_checks`]): not to run the tests itself.
fn merge_round_note(run: &[String], left: &[String]) -> Option<String> {
    if left.is_empty() {
        return None;
    }
    let checked = if run.is_empty() {
        "The worker runs no checks on the merge".to_owned()
    } else {
        format!(
            "After you finish, the worker checks the merge with {}",
            conflicts_named(run)
        )
    };
    Some(format!(
        "{checked}, and the pull request's CI runs the tests. Don't build or run the tests \
         yourself, and don't try other toolchains or other ways to run them."
    ))
}

/// The checks a round runs: the signed work's checks plus the folder's pull request
/// checks, each once. Without pull request checks, a CI fix also runs the folder's check
/// named like the failed CI check, when the requester may run it. A CI fix leaves the checks
/// in `ci` to the pull request's CI, which runs them on its push: they come second in the
/// answer. It runs the tests its log names instead (see [`failing_tests_check`]).
fn pull_round_checks(
    signed: &Evidence,
    share: &Share,
    access: Access,
    failed: Option<&str>,
    ci: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut names: Vec<String> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        if failed.is_some() && ci.iter().any(|c| c == name) {
            if !left.iter().any(|n| n == name) {
                left.push(name.to_owned());
            }
        } else if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    };
    for check in &signed.checks {
        add(&check.name);
    }
    if share.pull_request_checks.is_empty() {
        if let Some(name) = failed
            .and_then(|name| folder_check_for(share, name))
            .filter(|_| access >= Access::Full)
        {
            add(name);
        }
    } else {
        for name in &share.pull_request_checks {
            add(name);
        }
    }
    (names, left)
}

/// The folder's check named like failed CI check `failed`. GitHub can name an Actions check
/// `workflow / job`.
fn folder_check_for<'s>(share: &'s Share, failed: &str) -> Option<&'s str> {
    let job = failed.rsplit_once(" / ").map_or(failed, |(_, job)| job);
    [failed, job]
        .into_iter()
        .find_map(|name| share.checks.get_key_value(name))
        .map(|(name, _)| name.as_str())
}

/// The checks a CI fix's round leaves to the pull request's CI, and why: the folder's CI
/// checks, and the folder's check named like the failed one when CI ran it in less time than
/// this worker's recorded time for it (`worker_millis`, by check name and command, see
/// [`worker_check_millis`]). CI's run on the round's push then verifies the fix.
fn round_ci_checks(
    share: &Share,
    check: &FailedCheck,
    worker_millis: impl Fn(&str, &str) -> Option<u64>,
) -> (Vec<String>, Option<String>) {
    let mut ci = share.ci_checks.clone();
    let mut why = None;
    if let Some(name) = folder_check_for(share, &check.name)
        && !ci.iter().any(|c| c == name)
        && let Some(ci_millis) = check.millis
        && let Some(worker) = worker_millis(name, &share.checks[name])
        && ci_millis < worker
    {
        ci.push(name.to_owned());
        why = Some(format!(
            "CI ran `{name}` in {}; this worker usually takes {}",
            crate::check_history::span(ci_millis),
            crate::check_history::span(worker),
        ));
    }
    (ci, why)
}

/// This machine's recorded time for check `name` running `command` (see
/// [`crate::check_slots::CheckSlots::history`]).
fn worker_check_millis(name: &str, command: &str) -> Option<u64> {
    crate::check_slots::CheckSlots::for_user()
        .ok()?
        .history(name, command)
        .typical_millis()
}

/// What a CI fix's round says about the checks it left to CI (see [`round_ci_checks`]).
fn ci_verifies_note(left: &[String], faster: Option<&str>) -> Option<String> {
    if left.is_empty() {
        return None;
    }
    let mut note = format!(
        "CI verifies the fix: it runs {} on the new head, which this round left to it",
        conflicts_named(left)
    );
    if let Some(faster) = faster {
        note += &format!(" ({faster})");
    }
    Some(note + ".")
}

/// What a merge round says about the checks it left to the pull request's CI (see
/// [`merge_round_checks`]).
fn merge_verifies_note(left: &[String]) -> Option<String> {
    (!left.is_empty()).then(|| {
        format!(
            "CI verifies the merge: this round left {} to the pull request's CI, which runs \
             the tests on the new head.",
            conflicts_named(left)
        )
    })
}

/// How long a CI fix's round lets a check run without its change: twice the check's
/// recorded time on this worker, at least [`BASELINE_MIN`], at most the round's `timeout`.
fn baseline_limit(typical: Option<u64>, timeout: Duration) -> Duration {
    typical.map_or(timeout, |millis| {
        Duration::from_millis(millis.saturating_mul(2))
            .max(BASELINE_MIN)
            .min(timeout)
    })
}

const BASELINE_MIN: Duration = Duration::from_secs(5 * 60);

/// Why CI's failing tests plainly fail because of the pull request's change, if they do:
/// CI's `log` names a symbol the change's `added` lines declare, or every failing test it
/// names is in a file the change adds or changes (`files`; Rust tests by their function in
/// one of those files' `sources`). A CI fix's round then doesn't check whether they fail
/// without its fix.
fn plainly_caused(log: &str, files: &[String], added: &str, sources: &[String]) -> Option<String> {
    let failing = failing_tests(log);
    if failing.cargo.is_empty() && failing.node.is_empty() {
        return None;
    }
    let words: HashSet<&str> = log
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        .collect();
    let mut named: Vec<String> = declared_symbols(added)
        .into_iter()
        .filter(|symbol| symbol.len() >= 6 && words.contains(symbol.as_str()))
        .collect();
    if !named.is_empty() {
        named.sort();
        named.truncate(5);
        return Some(format!(
            "CI's log names {}, which the pull request adds",
            conflicts_named(&named)
        ));
    }
    let defined: HashSet<String> = sources.iter().flat_map(|s| declared_symbols(s)).collect();
    let in_change = failing.node.iter().all(|file| files.contains(file))
        && failing.cargo.iter().all(|test| {
            let function = test.rsplit("::").next().unwrap_or(test);
            defined.contains(function)
        });
    in_change.then(|| "the failing tests are in files the pull request adds or changes".into())
}

/// The names `text` declares: each word after `fn`, `function`, `struct`, `enum`, `trait`,
/// `type`, `class`, `const`, `static`, `mod` or `def`.
fn declared_symbols(text: &str) -> HashSet<String> {
    const DECLARE: [&str; 11] = [
        "fn", "function", "struct", "enum", "trait", "type", "class", "const", "static", "mod",
        "def",
    ];
    let mut symbols = HashSet::new();
    for line in text.lines() {
        let words: Vec<&str> = line
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
            .filter(|word| !word.is_empty())
            .collect();
        for pair in words.windows(2) {
            if DECLARE.contains(&pair[0])
                && pair[1]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
            {
                symbols.insert(pair[1].to_owned());
            }
        }
    }
    symbols
}

/// The name a CI fix gives the run of the tests CI's log says failed.
const FAILING_TESTS: &str = "failing tests";

/// The tests a CI log says failed: Rust tests (from cargo's `test <name> ... FAILED` and the
/// claims check's `TEST FAILED <id>`) and Node test files (`not ok N - <file>`, `✖ <file>`).
#[derive(Debug, Default, PartialEq, Eq)]
struct FailingTests {
    cargo: Vec<String>,
    node: Vec<String>,
}

/// At most this many failing tests of each kind run in a CI fix's round.
const MAX_FAILING_TESTS: usize = 30;

/// At most this many review threads no round acts on are listed on a step's card (#1213).
const MAX_HELD_LISTED: usize = 20;

fn failing_tests(log: &str) -> FailingTests {
    fn add(list: &mut Vec<String>, name: &str) {
        if list.len() < MAX_FAILING_TESTS && !list.iter().any(|n| n == name) {
            list.push(name.to_owned());
        }
    }
    let node_file = |file: &str| {
        [".js", ".cjs", ".mjs", ".ts"]
            .iter()
            .any(|ext| file.ends_with(ext))
            && !file.starts_with(['-', '/'])
            && !file.split('/').any(|part| part == "..")
            && file
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_./-".contains(c))
    };
    let mut found = FailingTests::default();
    for line in log.lines() {
        let line = strip_ansi(line);
        let words: Vec<&str> = line.split_whitespace().collect();
        for (i, word) in words.iter().enumerate() {
            let next = |n: usize| words.get(i + n).copied().unwrap_or("");
            match *word {
                "test" if next(2) == "..." && next(3) == "FAILED" && rust_test_name(next(1)) => {
                    add(&mut found.cargo, next(1));
                }
                // The claims check names a test by its target, then its path.
                "TEST" if next(1) == "FAILED" && rust_test_name(next(2)) => {
                    let id = next(2);
                    add(&mut found.cargo, id.rsplit("::").next().unwrap_or(id));
                }
                "not" if next(1) == "ok" && next(3) == "-" && node_file(next(4)) => {
                    add(&mut found.node, next(4));
                }
                "✖" if node_file(next(1)) => add(&mut found.node, next(1)),
                _ => {}
            }
        }
    }
    found
}

fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Whether `name` is a plain Rust test path, such as `shares::tests::keeps_ci_checks`.
fn rust_test_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(':')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

/// A Rust test path's function: `keeps_ci_checks` of `shares::tests::keeps_ci_checks`.
fn test_function(test: &str) -> &str {
    test.rsplit("::").next().unwrap_or(test)
}

/// The tests a `cargo test` check's `output` (its end, as a check keeps it) says failed, when
/// it accounts for every failure it reports: the `failures:` lists name as many tests as its
/// `test result: FAILED. … N failed` lines count, and cargo's closing error (`test failed, to
/// rerun pass …` or `N targets failed:`) counts as many failed targets as those lines. None
/// for any other output, such as a build error or one cut before a target's failures.
fn cargo_test_failures(output: &str) -> Option<Vec<String>> {
    let mut names: Vec<String> = Vec::new();
    let mut counted = 0;
    let mut failed_results = 0;
    let mut rerun_errors = 0;
    let mut targets_failed = None;
    let mut listing = false;
    for line in output.lines().map(strip_ansi) {
        let trimmed = line.trim();
        if listing {
            if line.starts_with(char::is_whitespace) && rust_test_name(trimmed) {
                if !names.iter().any(|name| name == trimmed) {
                    names.push(trimmed.to_owned());
                }
                continue;
            }
            listing = false;
        }
        if trimmed == "failures:" {
            listing = true;
        } else if let Some(counts) = trimmed.strip_prefix("test result: FAILED.") {
            failed_results += 1;
            counted += counts
                .split(';')
                .find_map(|part| part.trim().strip_suffix(" failed")?.parse::<usize>().ok())?;
        } else if trimmed.starts_with("error: test failed, to rerun pass") {
            rerun_errors += 1;
        } else if let Some(rest) = trimmed.strip_prefix("error: ") {
            let count = rest
                .strip_suffix(" targets failed:")
                .or_else(|| rest.strip_suffix(" target failed:"));
            if let Some(count) = count {
                targets_failed = Some(count.parse::<usize>().ok()?);
            }
        }
    }
    let targets = targets_failed.unwrap_or(rerun_errors);
    (failed_results > 0 && failed_results == targets && counted == names.len()).then_some(names)
}

/// Whether CI's `log` shows that its run went through all of its Rust tests instead of
/// stopping at the first target that failed: the claims gate's closing `N/M tests passed`,
/// nextest's `Summary … M tests run:` (not `N/M tests run:`, a run it cut short), or cargo's
/// `--no-fail-fast` closing `error: N targets failed:`.
fn ci_ran_every_test(log: &str) -> bool {
    let count = |word: &str| word.parse::<u64>().is_ok_and(|n| n > 0);
    log.lines().map(strip_ansi).any(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        words
            .windows(3)
            .any(|w| match (w[1], w[2].trim_end_matches(['.', ','])) {
                ("tests" | "test", "passed") => w[0]
                    .split_once('/')
                    .is_some_and(|(passed, all)| passed.parse::<u64>().is_ok() && count(all)),
                ("tests" | "test", "run:") | ("targets" | "target", "failed:") => count(w[0]),
                _ => false,
            })
    })
}

/// At most this many tests are named in a CI fix's warning about a check that fails only on
/// this worker.
const MAX_WARNED_TESTS: usize = 10;

/// What a CI fix's report says of a check that failed on this worker only in tests CI's own
/// run passed (see [`passed_in_ci`]), as a warning.
fn passed_in_ci_warning(check: &str, tests: &[String]) -> String {
    let listed = tests.len().min(MAX_WARNED_TESTS);
    let mut named = conflicts_named(&tests[..listed]);
    if tests.len() > listed {
        named += &format!(", and {} more", tests.len() - listed);
    }
    format!(
        "Warning: {} fails on this worker, passed in CI: {named}. CI verifies the fix on the \
         new head.",
        conflicts_named(&[check.to_owned()])
    )
}

/// The checks of a CI fix's round that failed only in tests CI's own run passed, with those
/// tests (issue #1301). A CI fix is judged by the tests CI's `log` names: once they pass here
/// (its `failing tests` check passed), a check whose `cargo test` output names every failure
/// it reports (see [`cargo_test_failures`]) doesn't stop the round when none of those tests is
/// one CI's log names, the log shows CI ran all its tests (see [`ci_ran_every_test`]), and
/// the pull request's `head`, which CI ran on, has each test's function. Empty unless every
/// failed check is such a check: a round with any other failure stops as before.
async fn passed_in_ci(
    wt: &Worktree,
    head: &str,
    log: &str,
    results: &[CheckResult],
) -> Vec<(String, Vec<String>)> {
    let failing_passed = results.iter().any(|r| r.name == FAILING_TESTS && r.passed);
    if !failing_passed || !ci_ran_every_test(log) {
        return Vec::new();
    }
    let ci_failing = failing_tests(log).cargo;
    let mut waived = Vec::new();
    for result in results.iter().filter(|r| !r.passed) {
        if result.name == FAILING_TESTS || result.stop_reason().is_some() {
            return Vec::new();
        }
        let Some(tests) = cargo_test_failures(&result.output) else {
            return Vec::new();
        };
        for test in &tests {
            let function = test_function(test);
            let ci_failed = ci_failing.iter().any(|t| test_function(t) == function);
            if ci_failed || !wt.declares_rust_fn(head, function).await {
                return Vec::new();
            }
        }
        waived.push((result.name.clone(), tests));
    }
    waived
}

/// The command a CI fix's round runs first, for the tests CI's log says failed, when it
/// `narrows` a check: one the round leaves to the pull request's CI, or the folder's check
/// named like the failed CI check. It is the folder's `cargo test` check (or plain
/// `cargo test` where CI runs some checks) filtered to those tests, and `node --test` with
/// the failing files.
fn failing_tests_check(log: &str, share: &Share, narrows: bool) -> Option<String> {
    if !narrows {
        return None;
    }
    let failing = failing_tests(log);
    let mut commands = Vec::new();
    let cargo_test = share
        .checks
        .values()
        .find(|command| command.trim_start().starts_with("cargo test"))
        .map(|command| command.trim())
        .or_else(|| (!share.ci_checks.is_empty()).then_some("cargo test"));
    if let Some(cargo_test) = cargo_test.filter(|_| !failing.cargo.is_empty()) {
        let mut command = cargo_test.to_owned();
        if !command.split_whitespace().any(|word| word == "--") {
            command += " --";
        }
        commands.push(format!("{command} {}", failing.cargo.join(" ")));
    }
    if !failing.node.is_empty() {
        commands.push(format!("node --test {}", failing.node.join(" ")));
    }
    (!commands.is_empty()).then(|| commands.join(" && "))
}

/// Splits a step's checks into those it leaves to the pull request's CI and those it runs.
/// A check the boss left to CI is left only in work for a pull request of a folder whose CI
/// runs it; otherwise it runs here like the step's other checks.
fn checks_to_run<'a>(
    task: &'a LlmTask,
    share: &Share,
    use_worktree: bool,
) -> (Vec<String>, Vec<&'a String>) {
    let to_ci = task.for_pull_request && use_worktree && share.pull_requests;
    let mut left: Vec<String> = Vec::new();
    let mut run: Vec<&String> = task.checks.iter().collect();
    for name in &task.left_to_ci {
        if run.contains(&name) || left.contains(name) {
            continue;
        }
        if to_ci && share.ci_checks.contains(name) {
            left.push(name.clone());
        } else {
            run.push(name);
        }
    }
    (left, run)
}

/// Says that a round merged its base first, as CI builds the pull request.
fn merged_base_note(base: Option<&str>, merge: &str) -> String {
    let short: String = merge.chars().take(7).collect();
    let base = base.unwrap_or("the base");
    format!(" Merged {base} first in `{short}`, as CI builds the pull request merged with it.")
}

struct FetchedPullBranch {
    repo: Repo,
    creds: GithubCredentials,
    commit: String,
}

struct PullStatuses<'a> {
    pulls: &'a dyn PullRequests,
    share: &'a str,
    report: &'a (dyn Fn(&str) + Sync),
    leftovers: &'a workspace::Leftovers,
    warned: bool,
}

impl PullStatuses<'_> {
    async fn set(&mut self, head: &str, state: CommitStatus, description: &str) {
        if let Err(error) = self
            .pulls
            .set_commit_status(self.share, head, state, description)
            .await
            && !self.warned
        {
            self.warned = true;
            let note = format!("couldn't set the proofkin commit status: {error:#}");
            (self.report)(&crate::redact::redact(&note).0);
        }
    }
}

/// Peer-delegated tasks an agent runs at once unless its owner sets another number
/// (`proofkin agent limits --tasks`); more are queued.
pub const MAX_CONCURRENT_TASKS: usize = 2;
/// Tasks that may wait for one of an agent's slots unless its owner sets another number
/// (`proofkin agent limits --queue`); more are refused.
pub const TASK_QUEUE: usize = 10;
/// Check slots and other profiles' running tasks can change between our own tasks.
const MACHINE_LOAD_INTERVAL: Duration = Duration::from_secs(1);
/// How often the agent looks whether its disk is short enough to remove build caches.
const CACHE_CLEAN_INTERVAL: Duration = Duration::from_secs(30);
const HOUR: Duration = Duration::from_secs(3600);
/// How often the agent looks whether a shared folder's toolchain is due to be measured again.
const TOOLCHAIN_POLL: Duration = Duration::from_secs(60);
/// How often the agent asks GitHub again about a shared folder's linked repository.
const GITHUB_CHECK_EVERY: Duration = HOUR;
/// How long a dropped peer may take to reconnect before `PeerDisconnected` is reported.
const DISCONNECT_GRACE: Duration = Duration::from_secs(2);
/// The longest wait for a peer that is reconnecting (see [`Agent::settle_peers`]), and
/// for a connection to a dropped peer to end its handshake before it is reported gone.
const SETTLE_WAIT: Duration = Duration::from_secs(10);
/// How long a new connection's peer may take to say hello before it is closed.
const HELLO_WAIT: Duration = Duration::from_secs(30);
/// How long ordinary tasks wait for a dropped peer before they fail or stop.
pub const TASK_GRACE: Duration = Duration::from_secs(60);
/// How long a plan step waits for its requester, and how long its result is kept.
const STEP_RETENTION: Duration = Duration::from_secs(24 * 3600);
/// How long a requester has to re-send its plan steps after reconnecting.
const STEP_REPLAY_GRACE: Duration = Duration::from_secs(120);
/// How long a requester waits for a peer running its plan step, in awake time.
const STEP_TASK_GRACE: Duration = Duration::from_secs(900);

/// Maximum number of recipients in a single private message.
pub const MAX_PRIVATE_CHAT_PEERS: usize = 64;
const MAX_PRIVATE_CHAT_BYTES: usize = 8_000;

/// How the agent reaches peers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Network {
    /// Over the internet: NAT hole punching, relays as fallback, and lookup of peers by
    /// endpoint id (n0's relay and DNS services, or the profile's own: `proofkin network`).
    #[default]
    Internet,
    /// Direct IP connections only (LAN, VPN, tests). No relays or lookup services.
    Local,
}

pub struct AgentConfig {
    /// Name this agent announces to peers.
    pub name: String,
    /// The release this agent announces and asks older peers to install.
    pub version: String,
    /// Profile holding live upgrade settings, commands and the upgrade feed.
    pub upgrade_profile: Option<crate::profile::Profile>,
    /// None for a build without the release updater.
    pub updater: Option<Arc<dyn PeerUpdater>>,
    /// The local sign-in service started this agent and restarts it on failure.
    pub service: bool,
    /// Identity; the public half is the agent's endpoint id.
    pub secret_key: SecretKey,
    pub network: Network,
    /// Self-hosted relays and lookup used instead of n0's on the internet (see
    /// [`crate::network`]); empty: n0's.
    pub services: crate::network::NetworkServices,
    /// The DNS resolver its endpoint uses; None: the system's. Tests record its lookups.
    pub dns_resolver: Option<iroh::dns::DnsResolver>,
    /// Asks GitHub about its folders' linked repositories (access, single sign-on, IP allow
    /// list, enterprise boundary), so its peers see what to fix; None: it doesn't.
    pub github_policy: Option<Arc<dyn crate::github_policy::GithubPolicy>>,
    /// UDP socket to bind (default: any port on all interfaces).
    pub bind: Option<SocketAddr>,
    /// Peers this agent accepts connections from and dials.
    pub trust: TrustStore,
    /// Advertise private chat only when the embedding application handles its owner events.
    pub private_chat: bool,
    /// Also consult saved grants for chat messages and context, so CLI revocations apply.
    pub chat_context_profile: Option<crate::profile::Profile>,
    /// Profile whose keep-awake setting applies to this agent's work, if managed.
    pub keep_awake_profile: Option<crate::profile::Profile>,
    /// The profile that keeps this agent's pause and its own peers' pauses.
    pub pause_profile: Option<crate::profile::Profile>,
    /// Runs LLM tasks that allowlisted peers delegate (none: no model tasks).
    pub executor: Option<Arc<dyn Executor>>,
    /// Serves on-demand checks even without a model executor or a team runner.
    pub serve_checks: bool,
    /// Where to record tasks peers ask this agent to run (none: no audit log).
    pub audit: Option<Arc<AuditLog>>,
    /// Folders peers' tasks may run in (each peer only in those granted to it).
    pub shares: ShareStore,
    /// The profile's repository links, if any, to describe those folders to peers.
    pub repos_path: Option<PathBuf>,
    /// The owner's own besides the allowlist's marks (see [`crate::trust::TrustStore::owns`]):
    /// its digital workers, for a digital worker its owner's agent, and its GitHub account. A
    /// peer that isn't the owner's own gets the owner's MCP servers only where an offer names
    /// it (see [`crate::shares::mcp_usable_by`]). With [`Self::repo_access`], read from the
    /// profile instead.
    pub own: crate::trust::Own,
    /// The owner's squads, for MCP offers that name a `#squad`.
    pub squads_path: Option<PathBuf>,
    /// The Proofkin home shared by check slots and machine load reports. None for agents
    /// that don't use a Proofkin home.
    pub machine_home: Option<PathBuf>,
    /// For a digital worker: the owner profile, shown to peers.
    pub owner: Option<String>,
    /// What this agent is for, shown to peers.
    pub role: Option<String>,
    /// Its providers' models: the defaults and the ones tasks may ask for, told to peers
    /// (and, see [`crate::models`], the reason a task asking for another is refused).
    pub models: crate::models::Models,
    /// Where folders shared with `--worktrees` keep their numbered worktrees and caches.
    pub worktrees_dir: PathBuf,
    /// Runs the team plans of team steps peers hand this agent (none: it refuses them).
    pub team: Option<Arc<crate::team::TeamRunner>>,
    /// Opens and follows the pull requests of peers' pull request steps, in folders whose
    /// owner allows them (none: it refuses them; see [`crate::pulls`]).
    pub pulls: Option<Arc<dyn crate::pulls::PullRequests>>,
    /// The program that serves a task's checks to its model while it works (this program;
    /// see [`crate::checks_mcp`]). None: the model gets no such tool.
    pub task_checks: Option<PathBuf>,
    /// Gives a task that asks for a folder's `workiq` MCP server Work IQ through a session
    /// of its own (see [`crate::workiq::gateway`]). None: such tasks are refused.
    pub workiq_gateway: Option<Arc<crate::workiq::gateway::Gateway>>,
    /// How long ordinary tasks wait for a dropped peer to come back (see [`TASK_GRACE`]).
    pub task_grace: Duration,
    /// How long served plan steps outlive their requester, and how long their results wait.
    pub step_retention: Duration,
    /// How long a reconnected requester has to ask again for its running plan steps.
    pub step_replay_grace: Duration,
    /// How much awake time to wait for a peer running a plan step to come back.
    pub step_task_grace: Duration,
    /// Where the next id for the tasks it gives peers is kept, so ids go on after a
    /// restart (none: they start at 1). A peer still running a task from before must
    /// never take a new task for it, nor a plan resumed after a restart a new one's.
    pub task_ids: Option<PathBuf>,
    /// Where this profile keeps the pull request steps it can ask to try again.
    pub pull_retries: Option<crate::profile::Profile>,
    /// What it remembers when it serves tasks: the knowledge put in front of each, and
    /// the lessons its verified tasks teach it (see [`crate::factory::memory`]).
    pub memory: Option<Arc<crate::factory::memory::WorkerMemory>>,
    /// For a digital worker: its owner's endpoint id. Its owner's tasks may have all its
    /// memory knows; names on its allowlist can change, so they never decide that.
    pub owner_id: Option<EndpointId>,
    /// For a deployed factory agent's worker: the release it runs (see
    /// [`crate::factory::deploy`]). Every task it serves gets the release's instructions
    /// first, within its budgets; during its canary it takes only its owner's canary tasks.
    pub deployed: Option<Arc<crate::factory::deploy::Deployed>>,
    /// What its owner publishes from their factory: each peer's catalog, and the bundles
    /// peers import (see [`crate::factory::catalog`]). None: it publishes nothing.
    pub publisher: Option<Arc<dyn crate::factory::catalog::Publisher>>,
    /// The stand-in its allowlisted peers ask in peer chat with `/ask-standin <question>`
    /// (see [`crate::standin::peers::InChat`]). None: such a message is only chat.
    pub standin: Option<Arc<crate::standin::peers::InChat>>,
    /// Measures the Rust toolchain of shared folders whose checks run Cargo, told to peers
    /// in their share info (see [`crate::setup::share_toolchain`]). None: it tells none.
    pub rust_tools: Option<Arc<dyn crate::setup::RustTools + Send + Sync>>,
    /// The PATH shared folders' checks get: the tools besides Rust's that they need (Node,
    /// Python, Go, the .NET SDK...) are looked up there and told to peers in their share info
    /// (see [`crate::check_tools::share_tools`]). None: it tells none.
    pub tool_path: Option<std::ffi::OsString>,
    /// Reviews pull requests for peers its owner opts in for (see
    /// [`crate::pulls::peer_review`]). None: it reviews for no one.
    pub reviewer: Option<Arc<dyn crate::pulls::peer_review::PeerReviewer>>,
    /// How it proves its owner's GitHub account to peers and checks theirs, on connect and
    /// daily (see [`crate::account_proof`]). None: it proves and checks none.
    pub accounts: Option<crate::account_proof::AccountChecks>,
    /// Records what each peer's tasks use of its owner's model accounts, refuses them at the
    /// caps its owner set, and sums it up each week (see [`crate::peer_usage`]). None: it
    /// records nothing.
    pub peer_usage: Option<Arc<crate::peer_usage::UsageBook>>,
    /// The profile whose saved allowlist successor statements and revocations change, with
    /// the live one (see [`crate::keys`]). None: they change only the live allowlist.
    pub key_profile: Option<crate::profile::Profile>,
    /// The successor statements of this agent's earlier keys, oldest first, the last one
    /// naming its key: it shows them to each peer it dials (see [`crate::keys::rotate`]).
    pub key_successors: Vec<crate::keys::KeySuccessor>,
    /// Its owner's recovery key, told to peers in its hello (see
    /// [`crate::keys::make_recovery_key`]).
    pub recovery: Option<EndpointId>,
    /// Warn its owner when a requester delegates unusually (see [`crate::unusual`]).
    pub watch_delegation: bool,
    /// Gives other people's peers its linked repositories' folders only as far as their
    /// GitHub accounts may read and write the repositories (see [`crate::repo_access`]).
    /// None: it doesn't check.
    pub repo_access: Option<Arc<crate::repo_access::RepoAccess>>,
    /// The folder owner's GitHub account, whom its tasks' commits are authored by (see
    /// [`crate::authorship`]). None: their git identity.
    pub commit_author: Option<Arc<dyn crate::authorship::OwnerAccount>>,
}

impl AgentConfig {
    pub fn new(name: impl Into<String>, secret_key: SecretKey) -> Self {
        Self {
            name: name.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            upgrade_profile: None,
            updater: None,
            service: false,
            secret_key,
            network: Network::Internet,
            services: Default::default(),
            dns_resolver: None,
            github_policy: None,
            bind: None,
            trust: TrustStore::default(),
            private_chat: false,
            chat_context_profile: None,
            keep_awake_profile: None,
            pause_profile: None,
            executor: None,
            serve_checks: false,
            audit: None,
            shares: ShareStore::default(),
            repos_path: None,
            own: Default::default(),
            squads_path: None,
            machine_home: None,
            owner: None,
            role: None,
            models: crate::models::Models::new(),
            worktrees_dir: std::env::temp_dir().join("proofkin-worktrees"),
            team: None,
            pulls: None,
            task_checks: None,
            workiq_gateway: None,
            task_grace: TASK_GRACE,
            step_retention: STEP_RETENTION,
            step_replay_grace: STEP_REPLAY_GRACE,
            step_task_grace: STEP_TASK_GRACE,
            task_ids: None,
            pull_retries: None,
            memory: None,
            owner_id: None,
            deployed: None,
            publisher: None,
            standin: None,
            rust_tools: None,
            tool_path: None,
            reviewer: None,
            accounts: None,
            peer_usage: None,
            key_profile: None,
            key_successors: Vec::new(),
            recovery: None,
            watch_delegation: false,
            repo_access: None,
            commit_author: None,
        }
    }
}

/// Notifications surfaced to the application embedding an [`Agent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    PeerConnected {
        name: String,
        id: EndpointId,
    },
    PeerDisconnected {
        name: String,
        id: EndpointId,
    },
    /// The first refused connection from a peer, or a batch of its later refusals.
    PeerRejected {
        id: EndpointId,
        /// None for the first refusal, otherwise the number not yet reported.
        count: Option<u64>,
    },
    /// A peer's load or its machine's load changed (see [`PeerInfo::load`]).
    PeerBusy {
        id: EndpointId,
    },
    /// A peer's account was checked (see [`crate::account_proof`]): it proved its GitHub
    /// account, or it was paused or resumed for it. `warn` when it was paused or its typed
    /// account disagrees.
    PeerAccount {
        warn: bool,
        text: String,
    },
    PauseChanged {
        paused: bool,
    },
    PeerPauseChanged {
        name: String,
        paused: bool,
        source: PauseSource,
    },
    PeerControl {
        warn: bool,
        text: String,
    },
    /// This agent reviews, or reviewed, a pull request for a peer with its own GitHub account
    /// (#1127), in words for its feed; the audit log has the review too.
    PeerReview {
        warn: bool,
        text: String,
    },
    /// What this agent did to its machine, such as removing idle worktrees' build caches
    /// while its disk was short. It is already in the agent's log.
    MachineNotice {
        text: String,
    },
    /// A request, decision or result in either direction.
    PeerUpgrade(UpgradeActivity),
    /// A peer's models, or the ones its account offers, changed (see
    /// [`PeerInfo::models`] and [`PeerInfo::offers`]).
    PeerModels {
        id: EndpointId,
    },
    /// A peer's shared folders changed, or what it measured of them, such as a folder's
    /// Rust toolchain (see [`PeerInfo::shares`]).
    PeerShares {
        id: EndpointId,
    },
    /// This agent's models, or the ones its accounts offer, changed (see
    /// [`Agent::set_models`] and [`Agent::set_offers`]).
    ModelsChanged,
    Chat {
        from: String,
        text: String,
        /// The peer it came from, as connected: `from` is only the name it gives.
        peer: EndpointId,
    },
    /// An owner-only message; never part of public chat or terminal logs.
    PrivateChat(PrivateChat),
    /// A peer delegated a task to this agent and it was accepted.
    TaskReceived {
        from: String,
        task_id: u64,
        provider: Provider,
        /// What it is part of on the peer's side (its run and step), if it says.
        origin: Option<Origin>,
        /// A team step: this agent's team runs it (with its folder's team plan), not
        /// a model of `provider`.
        team: bool,
    },
    /// A team step a peer handed this agent (task `task_id` from `from`) started its
    /// team run `run`, with these steps.
    TeamRun {
        from: String,
        task_id: u64,
        run: String,
        steps: Vec<crate::plan::Step>,
    },
    /// A step of that team run moved on.
    TeamStep {
        from: String,
        task_id: u64,
        step: String,
        state: Box<crate::plan::StepState>,
        review: Option<crate::plan::ReviewRound>,
    },
    /// A task received from a peer finished (done, failed or cancelled) and its
    /// result was sent back.
    TaskCompleted {
        from: String,
        task_id: u64,
        outcome: Outcome,
        /// Why a cancelled task stopped (e.g. "cancelled by boss").
        stop: Option<String>,
    },
    /// A peer's task was not run (not allowed to delegate, over its hourly limit,
    /// or a provider this agent doesn't serve).
    TaskRefused {
        from: String,
        task_id: u64,
        reason: String,
    },
    /// Someone (a peer, or this agent's own plan) asks this agent's user to approve
    /// a step; answer with [`Agent::answer_approval`].
    ApprovalRequested {
        id: u64,
        from: String,
        title: String,
    },
    /// The boss's model answered a local sign-off as the owner's delegate.
    ApprovalDelegated {
        title: String,
        provider: Provider,
        model: String,
        output: String,
    },
    /// Why the delegate left a sign-off to the owner, or no reason once it takes it up.
    ApprovalReviewChanged {
        id: u64,
        reason: Option<String>,
    },
    /// The profile's delegated sign-offs setting changed.
    DelegateSettingChanged,
    /// An approval request was answered or withdrawn.
    ApprovalClosed {
        id: u64,
    },
    /// The boss merged a plan's pull request with its own GitHub account.
    AutomaticMerge {
        text: String,
    },
    /// A pull request's merge, or every merge, was held or released (#1125).
    MergeHold {
        text: String,
    },
    /// The notice in Microsoft 365 of a sign-off that waits (titled `title`) couldn't be
    /// sent: why. It isn't sent again, and the sign-off still waits (docs/work-iq.md,
    /// section 7).
    NoticeFailed {
        title: String,
        error: String,
    },
    /// A peer reached a cap its owner set on its use of this agent's model accounts: its
    /// new tasks are refused until the cap's day or month is over (said once a day).
    UsageCapReached {
        name: String,
        text: String,
    },
    /// The week's summary of who used how much of this agent's model accounts.
    UsageSummary {
        text: String,
    },
    /// GitHub's rate limit for the token this agent checks pull requests with runs low, or
    /// ran out: it checks them less often until the limit resets.
    GithubRateLow {
        text: String,
    },
    /// What a peer publishes to this agent changed (see [`Agent::catalogs`]).
    Catalog {
        name: String,
        id: EndpointId,
        entries: usize,
    },
    /// The requester `name` (`id`) delegates unusually: its tasks an hour, or the access
    /// they use, is well above its usual (see [`crate::unusual`]).
    UnusualDelegation {
        name: String,
        id: EndpointId,
        text: String,
    },
    /// A peer's key changed on this allowlist, or a peer dropped this agent from its own
    /// (see [`crate::keys`]); `warn` when its owner should look.
    PeerKey {
        warn: bool,
        text: String,
    },
    /// A linked repository's folder was suspended for another person's peer, because its
    /// GitHub account can't read the repository (see [`crate::repo_access`]): why, and how to
    /// mark the peer as the owner's own if it is.
    ShareSuspended {
        text: String,
    },
    /// Once, after the upgrade that brought GitHub access checks, peers that already had a
    /// linked repository's folder were counted as the owner's own, so they keep it (see
    /// [`crate::repo_access::RepoAccess::upgrade`]): which, and how to take that back.
    PeersCountedOwn {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateChat {
    /// Set from the authenticated endpoint, never asserted by a peer's message.
    pub from: EndpointId,
    /// The fixed conversation identity: sorted endpoint ids, including the sender.
    pub members: Vec<EndpointId>,
    pub text: String,
}

impl PrivateChat {
    fn new(from: EndpointId, mut recipients: Vec<EndpointId>, text: String) -> Self {
        recipients.push(from);
        recipients.sort_unstable();
        Self {
            from,
            members: recipients,
            text,
        }
    }
}

fn validate_private_chat(
    sender: EndpointId,
    recipients: &mut [EndpointId],
    text: &str,
) -> Result<()> {
    if text.trim().is_empty() {
        bail!("Write a message before sending.");
    }
    if text.len() > MAX_PRIVATE_CHAT_BYTES {
        bail!("The message must be at most {MAX_PRIVATE_CHAT_BYTES} bytes.");
    }
    if recipients.is_empty() || recipients.len() > MAX_PRIVATE_CHAT_PEERS {
        bail!("Choose between 1 and {MAX_PRIVATE_CHAT_PEERS} recipients for a private chat.");
    }
    recipients.sort_unstable();
    if recipients.binary_search(&sender).is_ok()
        || recipients.windows(2).any(|pair| pair[0] == pair[1])
    {
        bail!("Choose each recipient once, not including yourself.");
    }
    Ok(())
}

/// What a peer publishes to this agent from its factory, as it last said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    /// The peer, as this agent's allowlist names it.
    pub name: String,
    pub entries: Vec<crate::protocol::CatalogItem>,
    /// When it said so (RFC 3339, UTC).
    pub at: String,
}

/// A peer's result for a delegated task or approval.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delivered {
    /// Done (and every check passed), or approved.
    pub ok: bool,
    pub output: String,
    pub evidence: Option<Evidence>,
    /// The task's commit as a patch, if it ran in a worktree and changed files.
    pub patch: Option<String>,
    /// The evidence is signed by the peer the task was sent to, for exactly this
    /// output (and patch).
    pub verified: bool,
    /// The task didn't run to the end there: the peer refused it, or stopped first.
    pub refused: bool,
    /// Why the machine stopped the task, rather than the work failing.
    pub stopped: Option<String>,
    /// The model that did the work, as the peer says (older peers don't).
    pub model: Option<String>,
    /// What the work used, as the peer's provider reported it (older peers don't say).
    pub usage: Option<Usage>,
}

/// The first id for the tasks an agent gives peers: the one kept at `path` (see
/// [`AgentConfig::task_ids`]), else 1.
fn first_task_id(path: Option<&Path>) -> u64 {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| text.trim().parse::<u64>().ok())
        .unwrap_or(1)
        .max(1)
}

/// A task or sign-off had no reply because its peer was unreachable or went away.
#[derive(Debug)]
pub struct PeerGone(pub String);

impl std::fmt::Display for PeerGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PeerGone {}

/// A peer gone on purpose (#1309): its owner removed it from the allowlist, or it said it was
/// stopping (its tasks ended with "… stopped before it finished the task"). A plan's steps on
/// it move at once rather than wait for it to come back. It lasts until the peer connects
/// again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Departure {
    /// Why, for a step's card: "w1 was removed from the allowlist" or "w1 stopped on purpose".
    pub why: String,
    /// Removed from the allowlist: it isn't back unless it is allowed again.
    pub removed: bool,
}

/// Whether a task's stop reason says its peer stopped on purpose before it finished it (Ctrl+C,
/// a service stop, **Stop** on a digital worker), not that it went offline or stopped to
/// install an upgrade (#1309).
fn stopped_on_purpose(stopped: &str) -> bool {
    stopped
        .strip_suffix(" stopped before it finished the task")
        .is_some_and(crate::profile::name_ok)
}

/// How busy a peer says it is with other agents' tasks (see [`Message::Load`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct PeerLoad {
    pub running: u32,
    pub queued: u32,
    pub slots: u32,
    /// Running or queued tasks that are this agent's.
    pub yours: u32,
    #[serde(skip_serializing_if = "WaitCounts::is_empty")]
    pub waiting: WaitCounts,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// The most tasks that may wait for its slots; older peers don't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_limit: Option<u32>,
    /// Whether it can take a task now, when it withholds its machine's readings from this
    /// agent (#1214).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<bool>,
    /// Its owner shares its machine's readings only with chosen peers, and not this agent:
    /// it sends its slots and `room` instead (#1214).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub machine_withheld: bool,
}

impl PeerLoad {
    /// Whether it refuses a new task now: its slots are taken and its queue is full.
    pub fn queue_full(&self) -> bool {
        self.queue_limit
            .is_some_and(|limit| self.running >= self.slots && self.queued >= limit)
    }

    /// "worker's queue is full, 10 of 10" when [`Self::queue_full`].
    pub(crate) fn queue_full_text(&self, name: &str) -> Option<String> {
        let limit = self.queue_limit.filter(|_| self.queue_full())?;
        Some(format!(
            "{name}'s queue is full, {} of {limit}",
            self.queued
        ))
    }
}

/// What a worker answers a task past its full queue: "worker's queue is full: 10 of 10".
fn queue_full_refusal(name: &str, queued: usize, limit: usize) -> String {
    format!("{name}'s queue is full: {queued} of {limit}")
}

/// The queue a refusal's `output` says was full, as (queued, limit).
pub(crate) fn queue_full_in(output: &str) -> Option<(u32, u32)> {
    let (_, rest) = output.split_once("'s queue is full: ")?;
    let (queued, rest) = rest.split_once(" of ")?;
    let limit: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((queued.trim().parse().ok()?, limit.parse().ok()?))
}

/// Whether a refusal's `output` says its peer is installing a Proofkin upgrade, as every
/// version that refuses tasks then says (#1264).
pub(crate) fn installing_upgrade(output: &str) -> bool {
    output.trim() == peer_upgrade::UPGRADING
}

/// An approval request waiting for this agent's user.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ApprovalInfo {
    pub id: u64,
    pub from: String,
    pub title: String,
    pub text: String,
    /// It comes with something to preview: "prototype" or "review pack" (see
    /// [`Agent::approval_preview`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<&'static str>,
    /// The owner's own plan sign-off can show the work it was asked to approve.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub plan_signoff: bool,
    /// It may also be answered by asking for changes (see [`Answer::Changes`]).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub changes: bool,
    /// Why the boss left a delegated sign-off for the owner to answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegation_error: Option<String>,
    /// A peer asks this agent to approve this pull request with its GitHub account (#1128):
    /// approving posts the APPROVE review; declining needs no note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<String>,
}

/// A local sign-off's snapshot of the earlier work it covers, in plan order.
pub(crate) type ApprovalSteps = Arc<[(String, crate::plan::StepState)]>;

/// How a person answers an approval request (see [`Agent::answer`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Approve,
    Reject,
    /// Not yet: the work is done again with their note, then they are asked again. Only
    /// for a request that offers it ([`ApprovalInfo::changes`]).
    Changes,
}

/// How the signed answer to an approval request that asks for changes starts; the
/// approver's name and note follow (see [`Agent::answer`]).
pub const CHANGES_ASKED: &str = "Changes asked for by ";

/// An approval request: what the approver sees, and how they may answer it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalAsk {
    pub title: String,
    pub text: String,
    /// What they can look at before answering, by path in the project: the UX prototype,
    /// review decks and design documents (see [`crate::preview`]).
    pub preview: BTreeMap<String, String>,
    /// They may also ask for changes (see [`Answer::Changes`]).
    pub changes: bool,
}

/// Has a digital worker's owner sign off each Microsoft 365 change of their task (see
/// [`crate::workiq::gateway::ChangeApprover`]): a signed approval request to the owner's
/// agent, as an `approve @peer` step's is, that counts only as the owner's signed approval of
/// exactly its text.
struct OwnerSignOff {
    agent: Agent,
    owner: EndpointId,
}

#[async_trait::async_trait]
impl crate::workiq::gateway::ChangeApprover for OwnerSignOff {
    async fn approve(
        &self,
        title: &str,
        text: &str,
        wait: Duration,
    ) -> crate::workiq::gateway::Approval {
        use crate::workiq::gateway::Approval;
        // An approver signs what it shows: a longer text would be cut, and its sign-off
        // wouldn't be of this change.
        if text.chars().count() > MAX_APPROVAL_TEXT {
            return Approval::Failed(format!(
                "the change is too long to show for a sign-off (over {MAX_APPROVAL_TEXT} \
                 characters)"
            ));
        }
        let ask = ApprovalAsk {
            title: title.to_owned(),
            text: text.to_owned(),
            // They may also ask for it to be done otherwise: the model gets their note.
            changes: true,
            ..Default::default()
        };
        let id = self.agent.new_task_id();
        let asked = self.agent.request_approval_as(Some(self.owner), id, &ask);
        // Not answered in time: dropping the request withdraws it on the owner's agent.
        let delivered = match crate::awake::timeout(wait, asked).await {
            None => return Approval::TimedOut,
            Some(Err(e)) => {
                return Approval::Failed(format!("the sign-off couldn't be asked for: {e:#}"));
            }
            Some(Ok(delivered)) => delivered,
        };
        let Some(evidence) = &delivered.evidence else {
            return Approval::Failed(format!(
                "the sign-off couldn't be asked for: {}",
                delivered.output
            ));
        };
        let signed = delivered.verified
            && evidence.kind == EvidenceKind::Approval
            && evidence.signer_id == self.owner.to_string()
            && evidence.prompt_sha256 == sha256_hex(text.as_bytes());
        if !signed {
            return Approval::Failed("the answer isn't the owner's sign-off of this change".into());
        }
        match evidence.approved {
            Some(true) => Approval::Approved,
            _ => Approval::Declined(
                delivered
                    .output
                    .split_once(": ")
                    .map(|(_, note)| note.trim().to_owned())
                    .unwrap_or_default(),
            ),
        }
    }

    fn notice_failed(&self, title: &str, error: &str) {
        self.agent.notice_failed(title, error);
    }
}

struct IncomingApproval {
    info: ApprovalInfo,
    requester: EndpointId,
    task_id: u64,
    preview: crate::preview::Sources,
    steps: Option<ApprovalSteps>,
}

/// Most open approval requests one peer may have with this agent.
const MAX_OPEN_APPROVALS: usize = 20;
/// The most of a request's text an approver is shown and signs, in characters.
const MAX_APPROVAL_TEXT: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerInfo {
    /// Local alias from the allowlist.
    pub name: String,
    /// The Proofkin release its hello announced, if any.
    pub version: Option<String>,
    pub id: EndpointId,
    pub capabilities: Vec<Provider>,
    /// Folders this peer shares with us for tasks (name and access we get).
    pub shares: Vec<ShareInfo>,
    /// Set if the peer is a digital worker: the profile that owns it.
    pub owner: Option<String>,
    /// What the peer is for, as its owner describes it.
    pub role: Option<String>,
    /// For a deployed factory agent: the release it runs, `name@version`.
    pub agent: Option<String>,
    /// How busy it says it is (newer peers report it).
    pub load: Option<PeerLoad>,
    /// Whether this agent's owner has stopped sending it new work.
    pub paused: bool,
    /// Whether this peer lets us control its availability.
    pub can_control: bool,
    /// What its control grant covers: its availability, its limits or both.
    pub control_scope: crate::protocol::ControlScope,
    /// What it reports to controllers (as opposed to its normal peer load).
    pub availability: crate::protocol::PeerAvailability,
    /// The machine it shares with other profiles in its Proofkin home, if it says.
    pub machine: Option<MachineInfo>,
    /// Its providers' default models and the ones tasks may ask for (empty: it didn't
    /// say, as older peers don't, or any model).
    pub models: crate::models::Models,
    /// The models its accounts offer that tasks may ask for, with the reasoning efforts
    /// each supports (empty: it lists none, as older peers and Claude and Codex don't).
    pub offers: crate::models::Offers,
}

impl PeerInfo {
    pub fn pause(&self) -> Option<PeerPaused> {
        pause::peer_pause(
            &self.name,
            self.paused,
            self.load,
            self.availability.standby,
            self.availability.pause,
        )
    }

    pub fn older_than_boss(&self) -> bool {
        self.older_than(env!("CARGO_PKG_VERSION"))
    }

    /// Without a comparable release, keep the same behavior as before versions were sent.
    pub(crate) fn older_than(&self, minimum: &str) -> bool {
        self.version
            .as_deref()
            .and_then(|version| version.parse::<crate::upgrade::Version>().ok())
            .zip(minimum.parse().ok())
            .is_some_and(|(version, minimum)| version < minimum)
    }
}

struct PeerHandle {
    conn_id: u64,
    name: String,
    version: Option<String>,
    /// The permission it advertised to us, and what we last advertised to it.
    can_upgrade: bool,
    advertised_upgrade: bool,
    can_control: bool,
    advertised_control: bool,
    /// What its control grant covers, and what we last advertised ours covers.
    control_scope: crate::protocol::ControlScope,
    advertised_scope: crate::protocol::ControlScope,
    availability: Option<crate::protocol::PeerAvailability>,
    legacy_control: Option<crate::protocol::ControlState>,
    sent_availability: Option<crate::protocol::PeerAvailability>,
    /// The last load sent it in place of this machine's readings (#1214): a change in the
    /// readings alone sends it nothing.
    sent_withheld_load: Option<Message>,
    /// The editing tasks in the folders it lets this agent use, as its load last said
    /// (#1286); none from older agents.
    folders: Option<BTreeMap<String, crate::protocol::FolderTasks>>,
    standby_goodbye: bool,
    addr: EndpointAddr,
    capabilities: Vec<Provider>,
    shares: Vec<ShareInfo>,
    owner: Option<String>,
    role: Option<String>,
    agent: Option<String>,
    load: Option<PeerLoad>,
    machine: Option<MachineInfo>,
    models: crate::models::Models,
    offers: crate::models::Offers,
    private_chat: bool,
    exact_effort: bool,
    chat_workiq: bool,
    /// It runs turns of this agent's lead sessions.
    lead_turns: bool,
    /// It runs its folders' checks on demand.
    check_runs: bool,
    /// The repositories whose pull requests it reviews for this agent (#1127).
    reviews: Vec<crate::pulls::peer_review::ReviewerInfo>,
    context_conn: Option<Connection>,
    tx: mpsc::UnboundedSender<Message>,
    close: Arc<Notify>,
}

/// A task this agent delegated, waiting for `peer`'s result. Tied to the peer, not
/// a connection, so it survives a duplicate connection being replaced.
struct PendingTask {
    peer: EndpointId,
    _work: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
    reply: oneshot::Sender<Result<Delivered, String>>,
    /// The request, re-sent over every new connection to `peer` until answered: a
    /// request queued on a connection that is then replaced would otherwise be lost.
    request: Option<Message>,
    /// Where the peer's progress reports go (none for approvals).
    progress: Option<mpsc::UnboundedSender<Progress>>,
    /// A restarted plan step has not yet been sent over a connection.
    rejoining: bool,
}

impl PendingTask {
    fn is_plan_step(&self) -> bool {
        matches!(&self.request, Some(Message::TaskRequest { origin, .. })
            if is_plan_step(origin.as_ref()))
    }
}

fn is_plan_step(origin: Option<&Origin>) -> bool {
    origin.is_some_and(|origin| origin.step.is_some())
}

/// How long an ordinary task's result is kept to answer a re-sent request.
const RECENT_RESULTS: Duration = Duration::from_secs(600);

/// The most alerts held for an allowlisted peer that isn't connected, and for how
/// long: they are sent when it connects.
const HELD_ALERTS: usize = 20;
const HOLD_ALERTS_FOR: Duration = Duration::from_secs(24 * 3600);

type TaskKey = (EndpointId, u64);

struct RecentResult {
    task: LlmTask,
    message: Message,
    at: tokio::time::Instant,
    plan_step: bool,
}

impl RecentResult {
    fn is_recent(&self, step_retention: Duration) -> bool {
        let retention = if self.plan_step {
            step_retention
        } else {
            RECENT_RESULTS
        };
        self.at.elapsed() < retention
    }
}

enum TaskStop {
    Requested,
    RequesterGone,
    RequesterAbsent,
    NotReplayed,
    Standby,
    /// Upgrade now: its agent installs a release without waiting for its tasks to end.
    Upgrade,
    Shutdown,
}

struct ServedTask {
    /// Keep a stopping task (without its sender) until its result is ready.
    cancel: Option<oneshot::Sender<TaskStop>>,
    plan_step: bool,
    label: Option<String>,
    /// The reconnect that started the wait for the requester to ask again.
    awaiting_replay: Option<u64>,
}

impl ServedTask {
    fn stop(&mut self, reason: TaskStop) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(reason);
        }
    }
}

/// Shared by all connections: deciding whether to start a task or replay its result
/// must be atomic, since old and new readers may handle the same request at once.
#[derive(Default)]
struct ServedTasks {
    running: HashMap<TaskKey, ServedTask>,
    recent: HashMap<TaskKey, RecentResult>,
    // Only the requester of a currently open pull request step can wake it, or ask it to
    // merge its base in (the flag).
    pulls: HashMap<TaskKey, (crate::pulls::retry::PullRef, Arc<Notify>, Arc<AtomicBool>)>,
    // Whether the requester paused a pull request step it runs here (#1035).
    paused_pulls: HashMap<TaskKey, watch::Sender<bool>>,
}

struct TaskRun {
    granted: Option<Access>,
    leftovers: workspace::Leftovers,
    /// The task's place in its requester's usage of this agent's accounts: recorded once it
    /// has run (see [`crate::peer_usage`]).
    counted: Option<crate::peer_usage::Admitted>,
}

/// What serving a peer's task produced.
struct Served {
    output: String,
    evidence: Evidence,
    patch: Option<String>,
    /// It did what was asked: every check passed (or the team run passed).
    ok: bool,
    stopped: Option<String>,
    /// The model that did the work, if the provider said (none for a team step).
    model: Option<String>,
    fallback: Option<Fallback>,
    /// What its model runs used, as the provider reported it (all its attempts').
    usage: Option<Usage>,
}

/// A served task's place in the queue or in a slot, until it finishes or is cancelled.
struct Place<'a> {
    inner: &'a Inner,
    id: TaskId,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.inner.update_slots(|slots| {
            if slots.holding.remove(&self.id).is_none() {
                slots.queue.retain(|task| task.id != self.id);
            }
        });
    }
}

/// A served task's wait outside the agent, suspended while it holds or queues for a slot.
struct OutsideWait<'a> {
    inner: &'a Inner,
    id: TaskId,
}

impl OutsideWait<'_> {
    fn set(&self, kind: WaitKind) {
        self.inner.update_slots(|slots| {
            slots.waiting.insert(self.id, kind);
        });
    }
}

impl Drop for OutsideWait<'_> {
    fn drop(&mut self) {
        self.inner.update_slots(|slots| {
            slots.waiting.remove(&self.id);
        });
    }
}

/// Sends `TaskCancel` to the peer if a delegated task's future is dropped before
/// the result arrives (and withdraws a local approval request).
struct CancelOnDrop {
    inner: Arc<Inner>,
    peer: EndpointId,
    task_id: u64,
    armed: bool,
}

impl CancelOnDrop {
    fn pull_run(&self) -> Option<(PathBuf, String, String, crate::pulls::retry::PullWork)> {
        let profile = self.inner.pull_retries.as_ref()?;
        let peer = self
            .inner
            .trust
            .lock()
            .unwrap()
            .get(&self.peer)?
            .name
            .clone();
        let pending = self.inner.pending.lock().unwrap();
        let request = pending.get(&self.task_id)?.request.as_ref()?;
        if let Message::TaskRequest {
            task_id: _,
            task,
            origin: Some(origin),
        } = request
            && let Some(ask) = &task.pull_request
        {
            let run = origin.run.clone()?;
            let step = origin.step.clone()?;
            let folder = task.share.clone();
            let branch = ask.branch.clone();
            let commit = ask.commit.clone();
            drop(pending);
            let repo = self
                .inner
                .peers
                .lock()
                .unwrap()
                .get(&self.peer)
                .and_then(|p| p.shares.iter().find(|s| Some(&s.name) == folder.as_ref()))
                .and_then(ShareInfo::repo_parts)
                .map(|(host, slug)| crate::pulls::retry::PullRepo {
                    host: host.to_owned(),
                    slug: slug.to_owned(),
                });
            return Some((
                profile.pull_retries_dir(),
                run,
                step,
                crate::pulls::retry::PullWork {
                    peer,
                    branch,
                    commit,
                    repo,
                },
            ));
        }
        None
    }

    fn send_pull_retry(&self) -> bool {
        self.send_to_peer(Message::PullRetry {
            task_id: self.task_id,
        })
    }

    /// Tells the peer whether this pull request step is paused (#1035).
    fn send_pull_pause(&self, paused: bool) -> bool {
        self.send_to_peer(Message::PullPause {
            task_id: self.task_id,
            paused,
        })
    }

    fn send_to_peer(&self, message: Message) -> bool {
        self.inner
            .peers
            .lock()
            .unwrap()
            .get(&self.peer)
            .is_some_and(|peer| peer.tx.send(message).is_ok())
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        // A lead turn's peer may call its tools no more, whatever ended it.
        self.inner.lead.end(self.task_id);
        if !self.armed {
            return;
        }
        // A run's step this agent leaves running while it stops (see
        // [`Agent::keep_on_exit`]): the run waits for it again after the restart.
        let kept = self.inner.kept.lock().unwrap().remove(&self.task_id);
        if kept && *self.inner.shutdown.borrow() {
            return;
        }
        self.inner.pending.lock().unwrap().remove(&self.task_id);
        if self.peer == self.inner.endpoint.id() {
            self.inner.withdraw_approval(&self.peer, self.task_id);
        } else if let Some(handle) = self.inner.peers.lock().unwrap().get(&self.peer) {
            let _ = handle.tx.send(Message::TaskCancel {
                task_id: self.task_id,
            });
        }
    }
}

/// A task sent to a peer, whose result (and progress) is still to come; dropping it
/// tells the peer to stop. See [`Agent::send_task`].
pub struct Delegation {
    guard: CancelOnDrop,
    reply: oneshot::Receiver<Result<Delivered, String>>,
    progress: mpsc::UnboundedReceiver<Progress>,
    pause: Option<watch::Receiver<bool>>,
}

/// How often a paused pull request step tells its peer again that it is paused (or, once
/// resumed, that it isn't), for a peer that reconnected or restarted meanwhile.
const PULL_PAUSE_RESEND: Duration = Duration::from_secs(10);

impl Delegation {
    /// The task's id on the wire (what the peer's log calls it).
    pub fn task_id(&self) -> u64 {
        self.guard.task_id
    }

    /// A pull request step whose peer makes no review, conflict or CI round, and doesn't
    /// merge, while `paused` is true (#1035).
    #[must_use]
    pub fn pause_with(mut self, paused: watch::Receiver<bool>) -> Self {
        self.pause = Some(paused);
        self
    }

    /// Waits for the result, giving `on_progress` what the peer reports meanwhile.
    pub async fn finish(mut self, mut on_progress: impl FnMut(Progress)) -> Result<Delivered> {
        let mut run = self.guard.pull_run();
        let task = self.guard.task_id;
        let mut keep = |progress: &Progress| {
            let pull = progress.pull.as_ref()?;
            let (dir, run, step, mut work) = run.take()?;
            // A rejoined task may have started waiting before its peer connected.
            if work.repo.is_none()
                && let Some((_, _, _, latest)) = self.guard.pull_run()
            {
                work.repo = latest.repo;
            }
            match crate::pulls::retry::Watching::keep(&dir, &run, &step, task, pull, work) {
                Ok(watch) => Some(watch),
                Err(error) => {
                    eprintln!(
                        "could not keep the pull request for run {run}, step {step}: {error:#}"
                    );
                    None
                }
            }
        };
        let mut watch: Option<crate::pulls::retry::Watching> = None;
        let mut retry = tokio::time::interval(Duration::from_secs(1));
        let mut pause = self.pause.take();
        let mut paused_ever = false;
        let mut resend = tokio::time::interval(PULL_PAUSE_RESEND);
        let result = loop {
            tokio::select! {
                result = &mut self.reply => break result,
                Some(progress) = self.progress.recv() => {
                    watch = watch.or_else(|| keep(&progress));
                    on_progress(progress);
                }
                _ = retry.tick(), if watch.is_some() => {
                    if let Some(watch) = &watch && watch.asked() && self.guard.send_pull_retry() {
                        watch.clear();
                    }
                }
                changed = async { pause.as_mut().unwrap().changed().await },
                    if pause.is_some() => {
                    if changed.is_err() {
                        pause = None;
                        continue;
                    }
                    let paused = *pause.as_mut().unwrap().borrow_and_update();
                    paused_ever |= paused;
                    if paused_ever {
                        self.guard.send_pull_pause(paused);
                    }
                }
                _ = resend.tick(), if pause.is_some() => {
                    let paused = *pause.as_ref().unwrap().borrow();
                    paused_ever |= paused;
                    if paused_ever {
                        self.guard.send_pull_pause(paused);
                    }
                }
            }
        };
        // The reply and progress use separate channels. Deliver facts already queued
        // for this task even when the reply was selected first.
        while let Ok(progress) = self.progress.try_recv() {
            watch = watch.or_else(|| keep(&progress));
            on_progress(progress);
        }
        self.guard.armed = false;
        reply_result(result)
    }
}

/// A pull request step's round (`round`), unless its requester pauses the step first
/// (#1309): then `Err(true)` once it began, and dropping `round` stops its model and checks
/// and drops what it changed and hasn't committed, or `Err(false)` if the step was paused
/// before it began.
async fn unless_paused<T>(
    paused: &mut watch::Receiver<bool>,
    round: impl std::future::Future<Output = T>,
) -> Result<T, bool> {
    if *paused.borrow() {
        return Err(false);
    }
    tokio::select! {
        biased;
        true = async { paused.wait_for(|paused| *paused).await.is_ok() } => Err(true),
        done = round => Ok(done),
    }
}

/// What a paused pull request step's card says (#1035), with the round in progress it
/// stopped (`dropped`), if it stopped one (#1309).
fn paused_note(dropped: Option<&str>) -> String {
    const NO_ROUND: &str = "no review, conflict or CI round until it is resumed";
    match dropped {
        Some(round) => format!(
            "paused by the plan's owner: stopped its {round} in progress and dropped what it \
             changed and hadn't committed; {NO_ROUND}"
        ),
        None => format!("paused by the plan's owner: {NO_ROUND}"),
    }
}

/// A pending task's reply as the caller sees it: failures from the channel mean the
/// peer is gone ([`PeerGone`]).
fn reply_result(
    result: Result<Result<Delivered, String>, oneshot::error::RecvError>,
) -> Result<Delivered> {
    match result {
        Ok(Ok(delivered)) => Ok(delivered),
        Ok(Err(error)) => Err(anyhow::Error::new(PeerGone(error))),
        Err(_) => Err(anyhow!("delegated task was dropped")),
    }
}

type TaskId = (EndpointId, u64);

struct WaitingTask {
    id: TaskId,
    /// Only editing tasks count against a folder's limit.
    folder: Option<String>,
    ready: oneshot::Sender<()>,
}

struct HeldTask {
    folder: Option<String>,
    _machine: Option<RunningTask>,
}

enum WaitKind {
    Github,
    Owner,
    Team,
}

#[derive(Default)]
struct Slots {
    queue: VecDeque<WaitingTask>,
    holding: HashMap<TaskId, HeldTask>,
    waiting: HashMap<TaskId, WaitKind>,
    machine: Option<MachineInfo>,
    machine_load_failed: bool,
    /// Why the next task waits with a slot free: the machine is short of resources.
    held: Option<String>,
    /// The tasks it runs at once and that may wait for a slot, as its limits set them
    /// (`proofkin agent limits --tasks --queue`); none: the defaults.
    tasks: Option<u32>,
    queue_limit: Option<u32>,
}

impl Slots {
    fn task_slots(&self) -> usize {
        self.tasks.map_or(MAX_CONCURRENT_TASKS, |n| n as usize)
    }

    fn queue_limit(&self) -> usize {
        self.queue_limit.map_or(TASK_QUEUE, |n| n as usize)
    }

    /// Takes the tasks and queue its `limits` set; whether they changed.
    fn set_limits(&mut self, limits: &ResourceLimits) -> bool {
        let changed = (self.tasks, self.queue_limit) != (limits.tasks, limits.queue);
        self.tasks = limits.tasks;
        self.queue_limit = limits.queue;
        changed
    }

    fn blocked_folder<'a>(&self, task: &'a WaitingTask, shares: &ShareStore) -> Option<&'a str> {
        let folder = task.folder.as_deref()?;
        let limit = shares.get(folder)?.task_limit?;
        let editing = self
            .holding
            .values()
            .filter(|task| task.folder.as_deref() == Some(folder))
            .count();
        (editing >= limit.get() as usize).then_some(folder)
    }

    fn fill(&mut self, shares: &ShareStore, machine: Option<&Machine>) {
        self.held = None;
        while self.holding.len() < self.task_slots() {
            // Take the oldest runnable task without reserving a slot for a blocked folder.
            let Some(index) = self
                .queue
                .iter()
                .position(|task| self.blocked_folder(task, shares).is_none())
            else {
                break;
            };
            if let Some(why) = machine.and_then(Machine::hold_task) {
                self.held = Some(why);
                break;
            }
            let running = match machine.map(Machine::start_task) {
                None => None,
                Some(Ok(Some(running))) => Some(running),
                Some(Ok(None)) => {
                    // Another agent on this machine took the last task of its budget.
                    let why = machine.and_then(Machine::hold_task);
                    self.held = why.or_else(|| Some(MACHINE_FULL.to_owned()));
                    break;
                }
                Some(Err(error)) => {
                    eprintln!("could not track a task's machine load: {error:#}");
                    None
                }
            };
            let task = self.queue.remove(index).expect("index in the queue");
            if task.ready.send(()).is_ok() {
                self.holding.insert(
                    task.id,
                    HeldTask {
                        folder: task.folder,
                        _machine: running,
                    },
                );
            }
        }
    }

    fn refresh_machine(&mut self, machine: Option<&Machine>) -> bool {
        let Some(machine) = machine else { return false };
        let next = match machine.load() {
            Ok(Some(load)) => {
                self.machine_load_failed = false;
                Some(load)
            }
            Ok(None) => return false,
            Err(error) => {
                if !self.machine_load_failed {
                    eprintln!("could not read machine load: {error:#}");
                    self.machine_load_failed = true;
                }
                None
            }
        };
        let changed = self.machine != next;
        self.machine = next;
        changed
    }

    /// Whether a task held back for resources can start now, or waits for another reason.
    fn hold_changed(&self, machine: Option<&Machine>) -> bool {
        !self.queue.is_empty()
            && self.held.is_some()
            && machine.and_then(Machine::hold_task) != self.held
    }

    fn queue_reports(&self, shares: &ShareStore, agent: &str) -> Vec<(TaskId, String)> {
        let mut agent_ahead = 0;
        let mut folder_ahead = HashMap::new();
        self.queue
            .iter()
            .map(|task| {
                let (waiting, ahead) = match self.blocked_folder(task, shares) {
                    Some(folder) => (
                        format!("waiting for folder {folder}: another task works there"),
                        folder_ahead.entry(folder).or_insert(0),
                    ),
                    None => (
                        self.held
                            .clone()
                            .unwrap_or_else(|| format!("waiting for a free slot on {agent}")),
                        &mut agent_ahead,
                    ),
                };
                let place = match *ahead {
                    0 => "next in line".to_owned(),
                    1 => "1 task ahead".to_owned(),
                    n => format!("{n} tasks ahead"),
                };
                *ahead += 1;
                (task.id, format!("{waiting} ({place})"))
            })
            .collect()
    }

    fn load_for(&self, peer: &EndpointId, serves: bool, paused: bool) -> Message {
        let yours = self
            .queue
            .iter()
            .map(|task| &task.id)
            .chain(self.holding.keys())
            .filter(|(p, _)| p == peer)
            .count();
        let mut waiting = WaitCounts::default();
        for (id, kind) in &self.waiting {
            if self.holding.contains_key(id) || self.queue.iter().any(|task| task.id == *id) {
                continue;
            }
            match kind {
                WaitKind::Github => waiting.github += 1,
                WaitKind::Owner => waiting.owner += 1,
                WaitKind::Team => waiting.team += 1,
            }
        }
        Message::Load {
            running: self.holding.len() as u32,
            queued: self.queue.len() as u32,
            slots: if serves { self.task_slots() as u32 } else { 0 },
            yours: yours as u32,
            waiting,
            paused,
            machine: self.machine.clone(),
            queue_limit: serves.then(|| self.queue_limit() as u32),
            room: None,
            machine_withheld: false,
            folders: None,
        }
    }

    /// The editing tasks in each of `folders` (#1286): running there and waiting for it,
    /// with how many of them are `peer`'s.
    fn folder_tasks(
        &self,
        folders: &[String],
        peer: &EndpointId,
    ) -> BTreeMap<String, crate::protocol::FolderTasks> {
        folders
            .iter()
            .map(|folder| {
                let here = |task: &Option<String>| task.as_deref() == Some(folder.as_str());
                let mut tasks = crate::protocol::FolderTasks::default();
                for (id, held) in &self.holding {
                    if here(&held.folder) {
                        tasks.running += 1;
                        tasks.yours += u32::from(id.0 == *peer);
                    }
                }
                for task in &self.queue {
                    if here(&task.folder) {
                        tasks.queued += 1;
                        tasks.yours += u32::from(task.id.0 == *peer);
                    }
                }
                (folder.clone(), tasks)
            })
            .collect()
    }

    /// Whether a new task would start now: it serves and isn't paused, a slot is free past
    /// the tasks waiting, and by its last reading the machine is neither short of memory or
    /// disk space nor running as many tasks as its budget allows.
    fn has_room(&self, serves: bool, paused: bool) -> bool {
        let machine_full = self.machine.as_ref().is_some_and(|machine| {
            machine
                .task_budget
                .is_some_and(|budget| machine.tasks_running >= budget)
                || machine.under_floor().is_some()
        });
        let held = self.held.is_some() && !self.queue.is_empty();
        let free = self.task_slots().saturating_sub(self.holding.len());
        serves && !paused && !machine_full && !held && free > self.queue.len()
    }

    /// What `peer` gets in place of [`Self::load_for`] when this machine's readings are
    /// withheld from it (#1214): its slots and whether there's room, without the machine.
    fn load_without_machine(&self, peer: &EndpointId, serves: bool, paused: bool) -> Message {
        let mut load = self.load_for(peer, serves, paused);
        if let Message::Load {
            machine,
            room,
            machine_withheld,
            ..
        } = &mut load
        {
            *machine = None;
            *room = Some(self.has_room(serves, paused));
            *machine_withheld = true;
        }
        load
    }
}

type OfferResult = Result<(), String>;
type OfferReady = watch::Receiver<Option<OfferResult>>;

#[derive(Default)]
struct OfferListings {
    active: BTreeMap<Provider, OfferReady>,
    errors: BTreeMap<Provider, String>,
}

#[derive(Default, serde::Serialize)]
pub(crate) struct OfferListStatus {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) listing: Vec<Provider>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) list_errors: BTreeMap<Provider, String>,
}

pub(crate) struct OfferListing {
    pub(crate) previous_error: Option<String>,
    ready: OfferReady,
}

impl OfferListing {
    pub(crate) async fn wait(mut self) -> OfferResult {
        match self.ready.wait_for(Option::is_some).await {
            Ok(ready) => ready.as_ref().expect("listing finished").clone(),
            Err(_) => Err("model listing stopped before it finished".into()),
        }
    }
}

/// Held only by the caller that starts the listing; other callers share its result.
pub(crate) struct OfferListRun {
    agent: Agent,
    provider: Provider,
    done: Option<watch::Sender<Option<OfferResult>>>,
}

impl OfferListRun {
    pub(crate) fn finish(mut self, found: Result<Vec<crate::models::Offered>>) {
        self.complete(found);
    }

    fn complete(&mut self, found: Result<Vec<crate::models::Offered>>) {
        let Some(done) = self.done.take() else {
            return;
        };
        let mut listings = self.agent.inner.offer_listings.lock().unwrap();
        listings.active.remove(&self.provider);
        let result = match found {
            Ok(offered) => {
                listings.errors.remove(&self.provider);
                self.agent.set_offers(self.provider, offered);
                Ok(())
            }
            Err(error) => {
                let error = format!("{error:#}");
                listings.errors.insert(self.provider, error.clone());
                let _ = self.agent.inner.events.send(Event::ModelsChanged);
                Err(error)
            }
        };
        done.send_replace(Some(result));
    }
}

impl Drop for OfferListRun {
    fn drop(&mut self) {
        if self.done.is_some() {
            self.complete(Err(anyhow!("model listing stopped before it finished")));
        }
    }
}

struct Inner {
    name: String,
    upgrades: peer_upgrade::Upgrades,
    controls: peer_control::Controls,
    /// How it proves its account and checks peers' (see [`peer_accounts`]).
    accounts: Option<crate::account_proof::AccountChecks>,
    /// The account challenges it sent and when it last checked each peer's account.
    account_checks: Mutex<peer_accounts::Challenges>,
    service: bool,
    endpoint: Endpoint,
    trust: Mutex<TrustStore>,
    refusals: Mutex<HashMap<EndpointId, Refusals>>,
    peers: Mutex<HashMap<EndpointId, PeerHandle>>,
    /// Peers being dialed, until the connection's handshake ends (see [`Dialing`]).
    dialing: Mutex<HashSet<EndpointId>>,
    /// Connections in their handshake (the hello each way), how many by peer: each is
    /// registered in `peers`, refused or closed once it ends (see [`Handshake`]).
    handshaking: Mutex<HashMap<EndpointId, usize>>,
    events: mpsc::UnboundedSender<Event>,
    private_chat: bool,
    chat_context_profile: Option<crate::profile::Profile>,
    /// The stand-in allowlisted peers ask in peer chat (see [`Inner::ask_standin`]).
    standin: Option<Arc<crate::standin::peers::InChat>>,
    context_serve_timeout: Duration,
    context_slots: Arc<Semaphore>,
    #[cfg(test)]
    context_before_release: Mutex<Option<ContextReleasePause>>,
    /// Its hello leaves out that it runs lead turns, as an older Proofkin's does.
    #[cfg(test)]
    hello_without_lead_turns: AtomicBool,
    next_conn_id: AtomicU64,
    shutdown: watch::Sender<bool>,
    paused: AtomicBool,
    /// Keep the work of this boss's plans off its own machine (see [`Agent::work_off`]).
    work_off: AtomicBool,
    keep_awake: Option<crate::keep_awake::Keeper>,
    workspaces: workspace::Workspaces,
    executor: Option<Arc<dyn Executor>>,
    serve_checks: bool,
    audit: Option<Arc<AuditLog>>,
    shares: Mutex<ShareStore>,
    repos_path: Option<PathBuf>,
    /// The owner's own besides the allowlist's marks (see [`AgentConfig::own`]).
    owners_own: crate::trust::Own,
    squads_path: Option<PathBuf>,
    /// What other people's peers may do in its linked repositories (see
    /// [`AgentConfig::repo_access`]).
    repo_access: Option<Arc<crate::repo_access::RepoAccess>>,
    /// Whom its tasks' commits are by (see [`AgentConfig::commit_author`]).
    commit_author: Option<Arc<dyn crate::authorship::OwnerAccount>>,
    /// Measures the toolchains of its Cargo folders (see [`Inner::watch_toolchains`]).
    rust_tools: Option<Arc<dyn crate::setup::RustTools + Send + Sync>>,
    toolchains: Mutex<crate::setup::Toolchains>,
    /// Where the other tools its folders' checks need are looked up (see
    /// [`Inner::watch_toolchains`]), and what was last found of them, by folder.
    tool_path: Option<std::ffi::OsString>,
    share_tools: Mutex<BTreeMap<String, Vec<crate::protocol::ShareTool>>>,
    /// Asks GitHub about its linked repositories (see [`Inner::watch_github_policy`]).
    github_policy: Option<Arc<dyn crate::github_policy::GithubPolicy>>,
    /// What GitHub last answered, by folder: the repository checked, when, and the answer.
    repo_checks: Mutex<BTreeMap<String, (String, Instant, crate::github_policy::RepoCheck)>>,
    /// Wakes [`Inner::watch_toolchains`] when the shared folders change.
    shares_changed: Notify,
    owner: Option<String>,
    role: Option<String>,
    /// Its providers' models, as now set (see [`Agent::set_models`]).
    models: Mutex<crate::models::Models>,
    /// The models its accounts offer, as last listed (see [`Agent::set_offers`]).
    offers: Mutex<crate::models::Offers>,
    offer_listings: Mutex<OfferListings>,
    task_log: Mutex<HashMap<EndpointId, VecDeque<Instant>>>,
    pending: Mutex<HashMap<u64, PendingTask>>,
    served: Mutex<ServedTasks>,
    served_finished: Notify,
    /// Peers reported via `PeerConnected` and not yet via `PeerDisconnected`.
    announced: Mutex<HashSet<EndpointId>>,
    /// Alerts for allowlisted peers that weren't connected, with when they were
    /// raised; sent when the peer connects (see [`Agent::alert`]).
    held: Mutex<HashMap<EndpointId, VecDeque<(Instant, String)>>>,
    next_task_id: AtomicU64,
    /// Where `next_task_id` is kept (see [`AgentConfig::task_ids`]), and a lock so the
    /// file always ends up with the latest value.
    task_ids: Option<PathBuf>,
    task_ids_write: Mutex<()>,
    pull_retries: Option<crate::profile::Profile>,
    /// Tasks (and approval requests) left running when this agent stops (see
    /// [`Agent::keep_on_exit`]).
    kept: Mutex<HashSet<u64>>,
    worktrees_dir: PathBuf,
    /// Approval requests waiting for this agent's user, by local id.
    approvals: Mutex<BTreeMap<u64, IncomingApproval>>,
    /// Serializes reading and publishing this profile setting to open sign-offs.
    delegate_signoffs: Mutex<watch::Sender<bool>>,
    /// Peers' tasks waiting for a slot and holding one.
    slots: Mutex<Slots>,
    machine: Option<Machine>,
    /// The last hour of each peer's machine, as their agents report it (issue #1112).
    machine_history: Mutex<crate::telemetry::MachineHistory>,
    /// What each served task last reported, by (peer, task id): sent again when its
    /// requester asks again after a reconnect.
    last_progress: Mutex<HashMap<(EndpointId, u64), Progress>>,
    team: Option<Arc<crate::team::TeamRunner>>,
    pulls: Option<Arc<dyn crate::pulls::PullRequests>>,
    task_checks: Option<PathBuf>,
    workiq_gateway: Option<Arc<crate::workiq::gateway::Gateway>>,
    task_grace: Duration,
    step_retention: Duration,
    step_replay_grace: Duration,
    step_task_grace: Duration,
    /// The connection whose loss started each peer's grace. Updated with `peers` locked
    /// first. Grace timers hold this lock through their effects so a reconnect cannot
    /// slip in between checking the lost connection and acting on it.
    left: Mutex<HashMap<EndpointId, Outage>>,
    /// Peers gone on purpose, with their name, until they connect again (see [`Departure`]).
    departed: Mutex<HashMap<EndpointId, (String, Departure)>>,
    memory: Option<Arc<crate::factory::memory::WorkerMemory>>,
    owner_id: Option<EndpointId>,
    deployed: Option<Arc<crate::factory::deploy::Deployed>>,
    publisher: Option<Arc<dyn crate::factory::catalog::Publisher>>,
    /// What each peer was last sent of this agent's catalog.
    catalog_sent: Mutex<HashMap<EndpointId, Vec<crate::protocol::CatalogItem>>>,
    /// What peers publish to this agent, by publisher.
    catalogs: Mutex<BTreeMap<EndpointId, Published>>,
    /// Bundles asked of peers and not received yet, by request id.
    bundles: Mutex<HashMap<u64, BundleWait>>,
    /// Reviews pull requests for peers its owner opts in for (#1127).
    reviewer: Option<Arc<dyn crate::pulls::peer_review::PeerReviewer>>,
    /// Pull request reviews asked of peers and not answered yet, by request id.
    review_waits: Mutex<HashMap<u64, peer_reviews::ReviewWait>>,
    /// Pull request approvals asked of peers and not answered yet, by request id.
    approve_waits: Mutex<HashMap<u64, peer_approvals::ApproveWait>>,
    /// Approvals peers asked of this agent that wait for its owner, by approval id.
    pull_approvals: Mutex<BTreeMap<u64, peer_approvals::PendingPull>>,
    /// When it approved a pull request for a peer: (requester, repository, Unix ms), for
    /// the hourly limit.
    approved_at: Mutex<Vec<(String, String, u64)>>,
    /// Lead turns sent to peers, and run for them.
    lead: lead::LeadTurns,
    /// What peers' tasks use of its owner's model accounts, and their caps (#1212).
    peer_usage: Option<Arc<crate::peer_usage::UsageBook>>,
    /// See [`AgentConfig::key_profile`].
    key_profile: Option<crate::profile::Profile>,
    /// See [`AgentConfig::key_successors`].
    key_successors: Vec<crate::keys::KeySuccessor>,
    /// The peers that took this agent's successor statements since it started.
    successors_presented: Mutex<HashSet<EndpointId>>,
    /// See [`AgentConfig::recovery`].
    recovery: Option<EndpointId>,
    /// Limits the key requests ([`crate::keys::ALPN`]) each key may send.
    key_rate: crate::keys::RateLimit,
    /// What each requester usually delegates, if its owner is warned of the unusual.
    delegation_watch: Option<Mutex<crate::unusual::Watch>>,
}

struct Refusals {
    next_report: tokio::time::Instant,
    pending: u64,
}

struct Outage {
    conn_id: u64,
    /// Dropped on reconnect to end the old outage's timers.
    _end: oneshot::Sender<()>,
}

/// A bundle asked of `peer`, waiting for its answer.
struct BundleWait {
    peer: EndpointId,
    reply: oneshot::Sender<Result<crate::protocol::Bundle, String>>,
}

/// A peer-to-peer agent on an iroh QUIC endpoint. Cheap to clone; all clones
/// share the same node.
#[derive(Clone)]
pub struct Agent {
    inner: Arc<Inner>,
}

type Bound = (Agent, mpsc::UnboundedReceiver<Event>);

impl Agent {
    pub async fn bind(config: AgentConfig) -> Result<Bound> {
        Self::bind_accepting(config, None, context::TIMEOUT).await
    }

    /// Also listens for single-use machine invites, apart from ordinary peer connections.
    pub async fn bind_with_invites(
        config: AgentConfig,
        invites: crate::invite::Acceptor,
    ) -> Result<Bound> {
        Self::bind_accepting(config, Some(invites), context::TIMEOUT).await
    }

    async fn bind_accepting(
        mut config: AgentConfig,
        invites: Option<crate::invite::Acceptor>,
        context_serve_timeout: Duration,
    ) -> Result<Bound> {
        let builder = crate::network::endpoint_builder(
            config.network,
            &config.services,
            config.dns_resolver,
        )?;
        let mut alpns = vec![ALPN.to_vec(), crate::keys::ALPN.to_vec()];
        if invites.is_some() {
            alpns.push(crate::invite::ALPN.to_vec());
        }
        let mut builder = builder.secret_key(config.secret_key).alpns(alpns);
        if let Some(addr) = config.bind {
            builder = builder
                .bind_addr(addr)
                .map_err(|e| anyhow!("invalid bind address {addr}: {e}"))?;
        }
        let endpoint = builder.bind().await.context("starting the iroh endpoint")?;
        let pause_profile = config
            .pause_profile
            .as_ref()
            .map(crate::profile::Profile::reload)
            .transpose()?;
        let paused = pause_profile
            .as_ref()
            .is_some_and(|p| p.config.paused || p.config.standby);
        let machine = config
            .machine_home
            .as_deref()
            .and_then(|home| match Machine::open(home) {
                Ok(machine) => Some(machine.with_worktrees(config.worktrees_dir.clone())),
                Err(error) => {
                    eprintln!("could not set up machine load reports: {error:#}");
                    None
                }
            });
        let (events, rx) = mpsc::unbounded_channel();
        let known_own = config.owner_id.into_iter().collect::<Vec<_>>();
        config.trust.upgrade_peer_owners(&config.shares, &known_own);
        let inner = Arc::new(Inner {
            name: config.name,
            upgrades: peer_upgrade::Upgrades::new(
                config.version,
                config.upgrade_profile,
                config.updater,
            ),
            controls: peer_control::Controls::new(pause_profile.clone()),
            accounts: config.accounts,
            account_checks: Mutex::default(),
            service: config.service,
            endpoint,
            trust: Mutex::new(config.trust),
            refusals: Mutex::new(HashMap::new()),
            peers: Mutex::new(HashMap::new()),
            dialing: Mutex::new(HashSet::new()),
            handshaking: Mutex::new(HashMap::new()),
            events,
            private_chat: config.private_chat,
            chat_context_profile: config.chat_context_profile,
            standin: config.standin,
            context_serve_timeout,
            context_slots: Arc::new(Semaphore::new(8)),
            #[cfg(test)]
            context_before_release: Mutex::new(None),
            #[cfg(test)]
            hello_without_lead_turns: AtomicBool::new(false),
            next_conn_id: AtomicU64::new(0),
            shutdown: watch::Sender::new(false),
            paused: AtomicBool::new(paused),
            work_off: AtomicBool::new(pause_profile.as_ref().is_some_and(|p| p.config.work_off)),
            keep_awake: config.keep_awake_profile.and_then(|profile| {
                match crate::keep_awake::Keeper::start(profile) {
                    Ok(keeper) => Some(keeper),
                    Err(error) => {
                        eprintln!("could not watch the keep-awake setting: {error}");
                        None
                    }
                }
            }),
            workspaces: workspace::Workspaces::new(
                config.executor.as_deref().and_then(Executor::bridge_pid),
            ),
            serve_checks: config.serve_checks || config.executor.is_some() || config.team.is_some(),
            executor: config.executor,
            audit: config.audit,
            shares: Mutex::new(config.shares),
            repos_path: config.repos_path,
            owners_own: config.own,
            squads_path: config.squads_path,
            repo_access: config.repo_access,
            commit_author: config.commit_author,
            rust_tools: config.rust_tools,
            toolchains: Mutex::default(),
            tool_path: config.tool_path,
            share_tools: Mutex::default(),
            github_policy: config.github_policy,
            repo_checks: Mutex::default(),
            shares_changed: Notify::new(),
            owner: config.owner,
            role: config.role,
            models: Mutex::new(config.models),
            offers: Mutex::new(crate::models::Offers::new()),
            offer_listings: Mutex::new(OfferListings::default()),
            task_log: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            served: Mutex::default(),
            served_finished: Notify::new(),
            announced: Mutex::new(HashSet::new()),
            held: Mutex::new(HashMap::new()),
            next_task_id: AtomicU64::new(first_task_id(config.task_ids.as_deref())),
            task_ids: config.task_ids,
            task_ids_write: Mutex::new(()),
            pull_retries: config.pull_retries,
            kept: Mutex::new(HashSet::new()),
            worktrees_dir: config.worktrees_dir,
            approvals: Mutex::new(BTreeMap::new()),
            delegate_signoffs: Mutex::new(watch::Sender::new(false)),
            slots: Mutex::new(Slots::default()),
            machine,
            machine_history: Mutex::default(),
            last_progress: Mutex::new(HashMap::new()),
            team: config.team,
            pulls: config.pulls,
            task_checks: config.task_checks,
            workiq_gateway: config.workiq_gateway,
            task_grace: config.task_grace,
            step_retention: config.step_retention,
            step_replay_grace: config.step_replay_grace,
            step_task_grace: config.step_task_grace,
            left: Mutex::new(HashMap::new()),
            departed: Mutex::new(HashMap::new()),
            memory: config.memory,
            owner_id: config.owner_id,
            deployed: config.deployed,
            publisher: config.publisher,
            catalog_sent: Mutex::new(HashMap::new()),
            catalogs: Mutex::new(BTreeMap::new()),
            bundles: Mutex::new(HashMap::new()),
            reviewer: config.reviewer,
            review_waits: Mutex::new(HashMap::new()),
            approve_waits: Mutex::new(HashMap::new()),
            pull_approvals: Mutex::new(BTreeMap::new()),
            approved_at: Mutex::new(Vec::new()),
            lead: lead::LeadTurns::default(),
            peer_usage: config.peer_usage,
            key_profile: config.key_profile,
            key_successors: config.key_successors,
            successors_presented: Mutex::new(HashSet::new()),
            recovery: config.recovery,
            key_rate: crate::keys::RateLimit::default(),
            delegation_watch: config
                .watch_delegation
                .then(|| Mutex::new(crate::unusual::Watch::default())),
        });
        if inner.machine.is_some() {
            tokio::spawn(inner.clone().watch_machine());
        }
        if inner.upgrades.managed() {
            tokio::spawn(inner.clone().watch_peer_upgrades());
        }
        if inner.rust_tools.is_some() || inner.tool_path.is_some() {
            tokio::spawn(inner.clone().watch_toolchains());
        }
        if inner.github_policy.is_some() && inner.repos_path.is_some() {
            tokio::spawn(inner.clone().watch_github_policy());
        }
        if inner.accounts.as_ref().is_some_and(|a| a.lookup.is_some()) {
            tokio::spawn(inner.clone().watch_accounts());
        }
        if inner.repo_access.is_some() {
            tokio::spawn(inner.clone().check_shares_after_upgrade());
        }
        if inner.peer_usage.is_some() {
            tokio::spawn(inner.clone().watch_usage_summary());
        }
        let agent = Self {
            inner: inner.clone(),
        };
        if let Some(profile) = pause_profile {
            agent.watch_pause(profile);
        }
        tokio::spawn(inner.clone().watch_controls());
        // Keys a successor statement replaced stop working when their grace periods end.
        let retiring: Vec<(EndpointId, u64)> = inner
            .trust
            .lock()
            .unwrap()
            .retiring
            .iter()
            .filter_map(|(old, r)| Some((old.parse().ok()?, r.until)))
            .collect();
        for (old, until) in retiring {
            inner.retire_at(old, until);
        }
        tokio::spawn(accept_loop(inner, invites));
        Ok((agent, rx))
    }

    pub fn name(&self) -> &str {
        &self.inner.name
    }

    pub fn service(&self) -> bool {
        self.inner.service
    }

    /// The factory release this agent runs as a deployed worker, if it runs one.
    pub fn deployed(&self) -> Option<Arc<crate::factory::deploy::Deployed>> {
        self.inner.deployed.clone()
    }

    /// This agent's public key; how peers identify and allowlist it.
    pub fn id(&self) -> EndpointId {
        self.inner.endpoint.id()
    }

    /// A digital worker's boss, identified by configuration, not a peer's claimed name.
    pub fn owner_id(&self) -> Option<EndpointId> {
        self.inner.owner_id
    }

    /// What other people's peers may do in its linked repositories, if it checks (see
    /// [`AgentConfig::repo_access`]).
    pub fn repo_access(&self) -> Option<Arc<crate::repo_access::RepoAccess>> {
        self.inner.repo_access.clone()
    }

    /// Current addresses (relay URL and/or IPs) other agents can dial.
    pub fn addr(&self) -> EndpointAddr {
        self.inner.endpoint.addr()
    }

    /// Waits until the endpoint is reachable through a relay (internet mode).
    pub async fn online(&self, timeout: Duration) -> bool {
        tokio::time::timeout(timeout, self.inner.endpoint.online())
            .await
            .is_ok()
    }

    /// The local model executor, if the agent has one. This never delegates to a peer.
    pub fn local_executor(&self) -> Option<&dyn Executor> {
        self.inner.executor.as_deref()
    }

    /// Providers this agent serves to peers (empty without an executor).
    pub fn capabilities(&self) -> Vec<Provider> {
        self.inner.capabilities()
    }

    /// What its machine had left when it last read it, if it reads it.
    pub fn machine_resources(&self) -> Option<crate::protocol::MachineResources> {
        self.inner
            .slots
            .lock()
            .unwrap()
            .machine
            .as_ref()
            .and_then(|machine| machine.resources.clone())
    }

    /// How far a controlling boss may set each of this agent's limits, from its owner's
    /// `limits` and `ranges`, the default floors from the machine's `resources`.
    pub fn limit_bounds(
        &self,
        limits: &ResourceLimits,
        ranges: &crate::protocol::LimitRanges,
        resources: Option<&crate::protocol::MachineResources>,
    ) -> crate::protocol::Bounds {
        self.inner.limit_bounds(limits, ranges, resources)
    }

    /// From now on its hello leaves out that it runs lead turns, as an older Proofkin's does.
    #[cfg(test)]
    pub(crate) fn hello_like_an_older_proofkin(&self) {
        self.inner
            .hello_without_lead_turns
            .store(true, Ordering::Relaxed);
    }

    /// Folders this agent shares (peers see only those granted to them).
    pub fn shares(&self) -> ShareStore {
        self.inner.shares.lock().unwrap().clone()
    }

    /// Dials an allowlisted peer. Returns once the connection is established;
    /// the handshake completes asynchronously and is reported via [`Event::PeerConnected`].
    /// A peer connected already, or being dialed (until that handshake ends), isn't dialed.
    pub async fn connect(&self, addr: impl Into<EndpointAddr>) -> Result<()> {
        dial(self.inner.clone(), addr.into()).await
    }

    /// Opens a fresh connection to a connected peer (e.g. after a network change).
    /// Tasks in flight either way carry on over whichever connection is kept.
    pub async fn reconnect(&self, peer: EndpointId) -> Result<()> {
        let addr = self
            .inner
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .map(|p| p.addr.clone())
            .ok_or_else(|| anyhow!("not connected to {}", peer.fmt_short()))?;
        dial_with(self.inner.clone(), addr, true).await
    }

    /// Waits while a peer is reconnecting, up to 10 seconds: one whose connection is in
    /// its handshake, or that dropped moments ago and may be back within the disconnect
    /// grace. A plan checked then ([`Agent::peers`]) sees it, not *not connected*: right
    /// after peers connect, or while a simultaneous dial's duplicate connection is
    /// replaced. Returns at once when none is.
    pub async fn settle_peers(&self) {
        let deadline = Instant::now() + SETTLE_WAIT;
        while self.inner.reconnecting() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Dials every allowlisted peer that isn't connected, now and then every
    /// `interval`, so the mesh heals after restarts and network changes.
    pub fn keep_connected(&self, interval: Duration) {
        let inner = self.inner.clone();
        let restart_boss = inner.upgrades.boss_to_reconnect();
        tokio::spawn(async move {
            let mut shutdown = inner.shutdown.subscribe();
            loop {
                let trusted: Vec<TrustedPeer> = inner.trust.lock().unwrap().peers.clone();
                for peer in trusted {
                    let mut addr = peer.addr();
                    if let Some(boss) = &restart_boss
                        && boss.id == addr.id
                    {
                        addr.addrs.extend(boss.addrs.iter().cloned());
                    }
                    let inner = inner.clone();
                    tokio::spawn(async move {
                        let _ = dial(inner, addr).await;
                    });
                }
                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                }
            }
        });
    }

    /// The ID of the machine this agent runs on (see [`MachineInfo`]), if it reports one.
    pub fn machine_id(&self) -> Option<String> {
        self.inner
            .machine
            .as_ref()
            .map(|machine| machine.id().to_owned())
    }

    /// Whether its plans keep work off this machine: no squad, `#any` or fallback step goes
    /// to an agent with its machine ID, even when no member elsewhere can run it. Its
    /// profile's setting (`proofkin machine work off`), read again as it changes.
    pub fn work_off(&self) -> bool {
        self.inner.work_off.load(Ordering::Relaxed)
    }

    /// Keeps work off this machine, or lets it run here, until its profile says otherwise.
    pub fn set_work_off(&self, off: bool) {
        self.inner.work_off.store(off, Ordering::Relaxed);
    }

    /// How long a plan step waits for its peer to come back: after a lost connection, or
    /// while it installs an upgrade (#1264).
    pub fn step_task_grace(&self) -> Duration {
        self.inner.step_task_grace
    }

    /// Why peer `name` is gone on purpose, if it is (#1309): removed from the allowlist, or it
    /// said it was stopping. None once it connects again.
    pub fn departure(&self, name: &str) -> Option<Departure> {
        self.inner
            .departed
            .lock()
            .unwrap()
            .values()
            .find(|(peer, _)| peer == name)
            .map(|(_, departure)| departure.clone())
    }

    pub fn peers(&self) -> Vec<PeerInfo> {
        let trust = self.inner.trust.lock().unwrap();
        let mut peers: Vec<_> = self
            .inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .map(|(id, p)| PeerInfo {
                name: p.name.clone(),
                version: p.version.clone(),
                id: *id,
                capabilities: p.capabilities.clone(),
                shares: crate::shares::with_tasks(&p.shares, p.folders.as_ref()),
                owner: p.owner.clone(),
                role: p.role.clone(),
                agent: p.agent.clone(),
                load: p.load,
                paused: trust.get(id).is_some_and(|entry| entry.paused),
                can_control: p.can_control,
                control_scope: p.control_scope,
                availability: p.work_availability(),
                machine: p.machine.clone(),
                models: p.models.clone(),
                offers: p.offers.clone(),
            })
            .collect();
        drop(trust);
        // Reports from one machine can arrive at different times. Use the busier report
        // until they agree, never the sum, so its peers get the same machine load.
        let mut machines = HashMap::new();
        for machine in peers.iter().filter_map(|p| p.machine.as_ref()) {
            let report = machines
                .entry(machine.id.clone())
                .or_insert_with(|| machine.clone());
            if (machine.load(), machine.checks_running) > (report.load(), report.checks_running) {
                *report = machine.clone();
            }
        }
        for peer in &mut peers {
            if let Some(machine) = &mut peer.machine {
                *machine = machines[&machine.id].clone();
            }
        }
        peers.sort_by(|a, b| a.name.cmp(&b.name));
        peers
    }

    /// The last hour of each connected peer's machine, by machine ID, oldest first.
    pub fn machine_history(&self) -> BTreeMap<String, Vec<crate::protocol::MachineSample>> {
        let now_ms = crate::check_history::now_ms();
        self.inner.machine_history.lock().unwrap().snapshot(now_ms)
    }

    /// The connected peers with their machines and the last hour of each, for
    /// `proofkin machines` (each check's typical costs are left for the caller to fill in
    /// from the profile's runs).
    pub fn machines_report(&self) -> crate::telemetry::MachinesReport {
        let peers = self.peers();
        let mut history = self.machine_history();
        let ids: HashSet<&str> = peers
            .iter()
            .filter_map(|peer| Some(peer.machine.as_ref()?.id.as_str()))
            .collect();
        history.retain(|id, _| ids.contains(id.as_str()));
        crate::telemetry::MachinesReport {
            peers: peers
                .into_iter()
                .map(|peer| crate::telemetry::MachinePeer {
                    name: peer.name,
                    version: peer.version,
                    machine: peer.machine,
                    running: peer.load.map_or(0, |load| load.running),
                    slots: peer.load.map_or(0, |load| load.slots),
                    withheld: peer.load.is_some_and(|load| load.machine_withheld),
                    costs: Vec::new(),
                })
                .collect(),
            history,
        }
    }

    /// Plan steps this agent sent `peer` and is still waiting for.
    pub fn pending_steps_to(&self, peer: EndpointId) -> usize {
        self.inner
            .pending
            .lock()
            .unwrap()
            .values()
            .filter(|p| p.peer == peer && p.is_plan_step())
            .count()
    }

    /// Tasks (and approvals) this agent sent `peer` and is still waiting for.
    pub fn pending_to(&self, peer: EndpointId) -> usize {
        self.inner
            .pending
            .lock()
            .unwrap()
            .values()
            .filter(|p| p.peer == peer)
            .count()
    }

    /// What the tasks this agent sent `peer` to work in its folder `folder`, still waiting
    /// for them, are part of (#1286): its own tasks there, by what each is part of.
    pub fn tasks_in_folder(&self, peer: EndpointId, folder: &str) -> Vec<Origin> {
        self.inner
            .pending
            .lock()
            .unwrap()
            .values()
            .filter(|p| p.peer == peer)
            .filter_map(|p| match &p.request {
                Some(Message::TaskRequest { task, origin, .. })
                    if task.share.as_deref() == Some(folder)
                        && task.pull_request.is_none()
                        && task.team.is_none()
                        && !task.question_only =>
                {
                    Some(origin.clone().unwrap_or_default())
                }
                _ => None,
            })
            .collect()
    }

    /// Closes the connection to `peer` without forgetting it: tasks in flight wait
    /// for it to reconnect according to their grace. For tools and tests.
    pub fn disconnect(&self, peer: EndpointId) -> bool {
        match self.inner.peers.lock().unwrap().get(&peer) {
            Some(handle) => {
                handle.close.notify_one();
                true
            }
            None => false,
        }
    }

    /// First connected peer (by name) that serves `provider`, preferring one not paused.
    pub fn find_peer(&self, provider: Provider) -> Option<PeerInfo> {
        self.peers()
            .into_iter()
            .filter(|p| p.capabilities.contains(&provider))
            .min_by_key(|p| p.pause().is_some())
    }

    /// The current allowlist.
    pub fn trusted(&self) -> TrustStore {
        self.inner.trust.lock().unwrap().clone()
    }

    /// Replaces the shared folders (e.g. a newly linked repository); connected peers
    /// learn what they may now use right away. Persisting them is up to the caller.
    pub fn set_shares(&self, shares: ShareStore) {
        self.inner.update_slots(|_| {
            *self.inner.shares.lock().unwrap() = shares;
        });
        self.inner.shares_changed.notify_one();
        self.inner.send_shares();
        // Turning approving off declines the approval requests waiting for the owner.
        self.inner.decline_revoked();
    }

    /// Reloads the shared folders from `path` (the built-in data folder is at `data`)
    /// when the shares or repository links change, checking every `every`.
    pub fn watch_shares(&self, path: PathBuf, data: PathBuf, every: Duration) {
        let agent = self.clone();
        tokio::spawn(async move {
            let mut shutdown = agent.inner.shutdown.subscribe();
            let modified =
                |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
            let versions = || {
                (
                    modified(&path),
                    agent.inner.repos_path.as_deref().and_then(modified),
                )
            };
            let (mut seen, mut reported) = (versions(), None);
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(every) => {}
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                }
                let now = versions();
                if now == seen {
                    continue;
                }
                match ShareStore::load(&path, data.clone()) {
                    Ok(shares) => {
                        if now.1 != seen.1 || shares != agent.shares() {
                            agent.set_shares(shares);
                        }
                        seen = now;
                    }
                    // Tried again next time (a writer may hold the file for a moment).
                    Err(e) if reported != Some(now) => {
                        reported = Some(now);
                        eprintln!("could not reload the shared folders: {e:#}");
                    }
                    Err(_) => {}
                }
            }
        });
    }

    /// This agent's providers' models, as now set.
    pub fn models(&self) -> crate::models::Models {
        self.inner.models.lock().unwrap().clone()
    }

    /// The models each provider offers this agent's accounts, as last listed (all of
    /// them, the ones it doesn't allow and those its account can't use too).
    pub fn listed(&self) -> crate::models::Offers {
        self.inner.offers.lock().unwrap().clone()
    }

    /// The models its accounts offer that its tasks may ask for, per provider listed:
    /// what peers learn for the providers it serves (see [`crate::models::for_peers`]).
    pub fn offers(&self) -> crate::models::Offers {
        self.inner.offers_for(None)
    }

    /// Changes this agent's models (e.g. from the web UI, or `profile.json` changed):
    /// its tasks run with them from now on, and connected peers learn them right
    /// away. Persisting them is up to the caller.
    pub fn set_models(&self, models: crate::models::Models) {
        {
            let mut now = self.inner.models.lock().unwrap();
            if *now == models {
                return;
            }
            *now = models.clone();
        }
        if let Some(executor) = &self.inner.executor {
            executor.set_models(models);
        }
        self.inner.models_changed();
    }

    /// Replaces the models `provider` offers this agent's account (as it lists them);
    /// connected peers learn the ones they may ask for right away.
    pub fn set_offers(&self, provider: Provider, offered: Vec<crate::models::Offered>) {
        {
            let mut offers = self.inner.offers.lock().unwrap();
            if offers.get(&provider) == Some(&offered) {
                // The page still needs to know that listing finished.
                let _ = self.inner.events.send(Event::ModelsChanged);
                return;
            }
            if offered.is_empty() {
                offers.remove(&provider);
            } else {
                offers.insert(provider, offered);
            }
        }
        self.inner.models_changed();
    }

    /// Reserves a listing, observes one already running, or skips a cached list if
    /// the caller only needs to fill in missing offers.
    pub(crate) fn begin_offer_listing(
        &self,
        provider: Provider,
        missing_only: bool,
    ) -> Option<(OfferListing, Option<OfferListRun>)> {
        let mut listings = self.inner.offer_listings.lock().unwrap();
        let previous_error = listings.errors.get(&provider).cloned();
        let (ready, run) = if let Some(ready) = listings.active.get(&provider) {
            (ready.clone(), None)
        } else {
            if missing_only && self.inner.offers.lock().unwrap().contains_key(&provider) {
                return None;
            }
            let (done, ready) = watch::channel(None);
            listings.active.insert(provider, ready.clone());
            let run = OfferListRun {
                agent: self.clone(),
                provider,
                done: Some(done),
            };
            let _ = self.inner.events.send(Event::ModelsChanged);
            (ready, Some(run))
        };
        let listing = OfferListing {
            previous_error,
            ready,
        };
        Some((listing, run))
    }

    pub(crate) fn offers_with_list_status(
        &self,
        providers: &[Provider],
    ) -> (crate::models::Offers, OfferListStatus) {
        let listings = self.inner.offer_listings.lock().unwrap();
        let status = OfferListStatus {
            listing: listings
                .active
                .keys()
                .filter(|p| providers.contains(p))
                .copied()
                .collect(),
            list_errors: listings
                .errors
                .iter()
                .filter(|(p, _)| providers.contains(p))
                .map(|(p, e)| (*p, e.clone()))
                .collect(),
        };
        (self.offers(), status)
    }

    /// Lists the models each of `executor`'s providers offers this agent's accounts
    /// (see [`Agent::set_offers`]); returns why a list failed, per provider.
    pub async fn learn_offers(&self, executor: &dyn Executor) -> BTreeMap<Provider, String> {
        let mut failed = BTreeMap::new();
        for provider in executor.providers() {
            let (listing, run) = self.begin_offer_listing(provider, false).unwrap();
            if let Some(run) = run {
                run.finish(executor.list_models(provider).await);
            }
            if let Err(error) = listing.wait().await {
                failed.insert(provider, error);
            }
        }
        failed
    }

    /// Applies `profile`'s models (with its owner's, for a digital worker) whenever its
    /// `profile.json`, or its owner's, changes, checking every `every`: e.g. `proofkin
    /// models allow` run while the agent runs, or the owner's Models dialog, take effect
    /// for peers right away. `executor` runs this agent's own tasks, if it isn't the
    /// agent's. Also picks up changes to the profile's delegated sign-offs setting, and
    /// while automatic approvals are forbidden (by these files or the enterprise's managed
    /// settings files, also watched) turns `auto` approve settings into `ask` (#1209).
    pub fn watch_models(
        &self,
        profile: crate::profile::Profile,
        executor: Option<Arc<dyn Executor>>,
        every: Duration,
    ) {
        let agent = self.clone();
        let mut files = vec![profile.dir.join("profile.json")];
        if let Some(owner) = &profile.config.owner
            && let Some(root) = profile.dir.parent()
        {
            files.push(root.join(owner).join("profile.json"));
        }
        files.extend(crate::pulls::peer_approve::managed_settings_paths());
        let modified = |files: &[PathBuf]| -> Vec<Option<std::time::SystemTime>> {
            files
                .iter()
                .map(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok())
                .collect()
        };
        let (mut seen, mut reported) = (None, None);
        tokio::spawn(async move {
            let mut shutdown = agent.inner.shutdown.subscribe();
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                }
                let now = modified(&files);
                if seen.as_ref() == Some(&now) {
                    continue;
                }
                match agent.reload_delegate_setting(&profile) {
                    Ok((fresh, _)) => {
                        seen = Some(now);
                        let models = fresh.models();
                        if let Some(executor) = &executor {
                            executor.set_models(models.clone());
                        }
                        agent.set_models(models);
                        if let Err(e) = agent.forbid_auto_approvals(&fresh) {
                            eprintln!("could not turn automatic approvals into asking: {e:#}");
                        }
                    }
                    // Tried again next time (a writer may hold the file for a moment).
                    Err(e) if reported.as_ref() != Some(&now) => {
                        reported = Some(now);
                        eprintln!("could not reload the model settings: {e:#}");
                    }
                    Err(_) => {}
                }
            }
        });
    }

    /// Reads the setting and subscribes from that same version, so an enable that
    /// races with opening a sign-off can't be missed.
    pub(crate) fn reload_delegate_setting(
        &self,
        profile: &crate::profile::Profile,
    ) -> Result<(crate::profile::Profile, watch::Receiver<bool>)> {
        let setting = self.inner.delegate_signoffs.lock().unwrap();
        let fresh = profile.reload()?;
        if setting.send_if_modified(|enabled| {
            let changed = *enabled != fresh.config.delegate_signoffs;
            *enabled = fresh.config.delegate_signoffs;
            changed
        }) {
            let _ = self.inner.events.send(Event::DelegateSettingChanged);
        }
        Ok((fresh, setting.subscribe()))
    }

    /// Adds or updates an allowlisted peer and dials it. Persisting the allowlist
    /// is up to the caller.
    pub fn allow(&self, peer: TrustedPeer) {
        let (id, addr) = (peer.id, peer.addr());
        self.inner.trust.lock().unwrap().allow(peer);
        // A connected peer learns its new folder grants right away.
        let shares = self.inner.shares_for(&id);
        let reviews = self.inner.reviews_for(&id);
        if let Some(handle) = self.inner.peers.lock().unwrap().get(&id) {
            let _ = handle.tx.send(Message::Shares { shares });
            let _ = handle.tx.send(Message::Reviews { reviews });
        }
        // And what it is published now.
        self.inner.refresh_catalog();
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let _ = dial(inner, addr).await;
        });
    }

    /// Ignores a peer live, with the old keys that still worked as it. Persisting the ignore
    /// is up to the caller.
    pub fn ignore_peer(&self, id: EndpointId) {
        let (ids, name) = {
            let mut trust = self.inner.trust.lock().unwrap();
            let name = trust.get(&id).map(|peer| peer.name.clone());
            let mut ids = trust.retiring_for(&id);
            ids.push(id);
            trust.ignore(id);
            (ids, name)
        };
        self.inner.drop_peers(&ids, name.as_deref());
    }

    /// Drops the allowlisted peer `id` at once (`proofkin peers revoke`): ignores it live,
    /// closing its connections, then tells it so; gives what it answered. Persisting the
    /// ignore is up to the caller.
    pub async fn revoke_peer(&self, id: EndpointId) -> Result<String> {
        let saved = self
            .inner
            .trust
            .lock()
            .unwrap()
            .get(&id)
            .map(|p| (p.id, p.addr()));
        let (id, addr) = saved.unwrap_or_else(|| (id, EndpointAddr::new(id)));
        let addr = match self.inner.peers.lock().unwrap().get(&id) {
            Some(peer) => peer.addr.clone(),
            None => addr,
        };
        self.ignore_peer(id);
        crate::keys::ask(&self.inner.endpoint, addr, &crate::keys::Request::Dropped)
            .await?
            .into_result()
    }

    /// Marks the peer `id` live as another person's peer, or as its owner's own (see
    /// [`TrustStore::set_other_person`]), and sends the load that goes with it. Persisting it
    /// is up to the caller.
    pub fn set_other_person(&self, id: EndpointId, other_person: bool) {
        self.inner
            .trust
            .lock()
            .unwrap()
            .set_other_person(id, other_person);
        self.announce_load();
    }

    /// Shares this machine's readings live with another person's peer `id`, or stops (see
    /// [`TrustStore::set_machine_readings`]), and sends the load that goes with it.
    /// Persisting it is up to the caller.
    pub fn set_machine_readings(&self, id: EndpointId, share: bool) {
        self.inner
            .trust
            .lock()
            .unwrap()
            .set_machine_readings(id, share);
        self.announce_load();
    }

    fn announce_load(&self) {
        let slots = self.inner.slots.lock().unwrap();
        self.inner.announce_load(&slots);
    }

    /// The warnings of the last day that a requester delegated unusually, newest first
    /// (see [`crate::unusual`]).
    pub fn unusual_delegations(&self) -> Vec<crate::unusual::Warning> {
        self.inner
            .delegation_watch
            .as_ref()
            .map(|watch| watch.lock().unwrap().recent(crate::runs::unix_now()))
            .unwrap_or_default()
    }

    /// Removes a peer (by name or id) from the allowlist and disconnects it. The tasks this
    /// agent gave it are told to stop and fail at once, so a plan's steps there move (#1309).
    /// Returns whether it was on the allowlist.
    pub fn remove_trusted(&self, name_or_id: &str) -> bool {
        let (ids, name) = {
            let mut trust = self.inner.trust.lock().unwrap();
            let matching: Vec<(EndpointId, String)> = trust
                .peers
                .iter()
                .filter(|p| p.name == name_or_id || p.id.to_string() == name_or_id)
                .map(|p| (p.id, p.name.clone()))
                .collect();
            let name = matching.first().map(|(_, name)| name.clone());
            // The old keys that still worked as them go with them.
            let mut all: Vec<EndpointId> = matching
                .iter()
                .flat_map(|(id, _)| trust.retiring_for(id))
                .collect();
            all.extend(matching.iter().map(|(id, _)| *id));
            trust.remove(name_or_id);
            (all, name)
        };
        self.inner.drop_peers(&ids, name.as_deref());
        name.is_some()
    }

    /// Queues a chat message for every connected, allowlisted peer.
    pub fn broadcast(&self, text: impl Into<String>) -> usize {
        let msg = Message::Chat {
            from: self.inner.name.clone(),
            text: text.into(),
        };
        self.inner.with_chat_allowlist(|allowed| {
            self.inner
                .peers
                .lock()
                .unwrap()
                .iter()
                .filter(|(id, peer)| allowed(id) && peer.tx.send(msg.clone()).is_ok())
                .count()
        })
    }

    /// Connected, allowlisted peers that advertised private chat support.
    pub fn private_chat_peers(&self) -> HashSet<EndpointId> {
        self.inner.with_chat_allowlist(|allowed| {
            self.inner
                .peers
                .lock()
                .unwrap()
                .iter()
                .filter(|(id, peer)| {
                    peer.private_chat && !peer.standby() && !peer.tx.is_closed() && allowed(id)
                })
                .map(|(id, _)| *id)
                .collect()
        })
    }

    /// Queues a private message directly to its explicit recipients. Validate the whole
    /// audience before the first enqueue. This is not a delivery receipt and never retries
    /// over another route, broadcasts, or holds messages for peers that connect later.
    pub fn send_private_chat(
        &self,
        mut recipients: Vec<EndpointId>,
        text: String,
    ) -> Result<PrivateChat> {
        if !self.inner.private_chat {
            bail!("Private chat isn't enabled for this agent.");
        }
        validate_private_chat(self.id(), &mut recipients, &text)?;
        self.inner.with_chat_allowlist(|allowed| {
            let peers = self.inner.peers.lock().unwrap();
            let mut targets = Vec::with_capacity(recipients.len());
            for id in &recipients {
                if !allowed(id) {
                    bail!("A selected recipient is not on the allowlist.");
                }
                let Some(peer) = peers.get(id).filter(|peer| !peer.tx.is_closed()) else {
                    bail!("A selected recipient is not connected.");
                };
                if peer.standby() {
                    bail!("{} is offline (standby).", peer.name);
                }
                if !peer.private_chat {
                    bail!("A selected recipient doesn't support private chat.");
                }
                targets.push(peer);
            }
            let message = Message::PrivateChat {
                recipients: recipients.clone(),
                text: text.clone(),
            };
            for peer in targets {
                if peer.tx.send(message.clone()).is_err() {
                    bail!(
                        "A connection closed while sending. Some recipients may have received the message."
                    );
                }
            }
            Ok(PrivateChat::new(self.id(), recipients, text))
        })
    }

    /// Sends an alert, a chat message the team must see, to every connected peer and
    /// holds it for the allowlisted peers that aren't connected: each gets it when it
    /// connects (the last [`HELD_ALERTS`], up to [`HOLD_ALERTS_FOR`] old, while this
    /// agent runs). Returns how many peers it was sent to now.
    pub fn alert(&self, text: impl Into<String>) -> usize {
        if self.standby() {
            return 0;
        }
        let text = text.into();
        let allowlisted: Vec<EndpointId> = self
            .inner
            .trust
            .lock()
            .unwrap()
            .peers
            .iter()
            .map(|p| p.id)
            .collect();
        let msg = Message::Chat {
            from: self.inner.name.clone(),
            text: text.clone(),
        };
        // Held under the peers lock: a peer registering now gets it either way.
        let peers = self.inner.peers.lock().unwrap();
        let sent = peers
            .values()
            .filter(|p| p.tx.send(msg.clone()).is_ok())
            .count();
        let now = Instant::now();
        let mut held = self.inner.held.lock().unwrap();
        for id in allowlisted.into_iter().filter(|id| !peers.contains_key(id)) {
            let queue = held.entry(id).or_default();
            queue.retain(|(at, _)| now.duration_since(*at) < HOLD_ALERTS_FOR);
            queue.push_back((now, text.clone()));
            while queue.len() > HELD_ALERTS {
                queue.pop_front();
            }
        }
        sent
    }

    /// Peers that can answer a chat question without exposing a workspace to its model.
    /// Like chat, this follows the saved allowlist without a restart.
    pub(crate) fn chat_context_peers(&self) -> HashSet<EndpointId> {
        self.inner.with_chat_allowlist(|allowed| {
            self.inner
                .peers
                .lock()
                .unwrap()
                .iter()
                .filter(|(id, peer)| allowed(id) && live_context(peer))
                .map(|(id, _)| *id)
                .collect()
        })
    }

    /// Peers that offered Work IQ for this agent's questions in their hello.
    pub(crate) fn chat_workiq_peers(&self) -> HashSet<EndpointId> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, peer)| peer.chat_workiq.then_some(*id))
            .collect()
    }

    /// Candidate sources only; previewing does not open a stream to any peer.
    pub(crate) fn chat_context_sources(&self, responder: Option<EndpointId>) -> Vec<EndpointId> {
        self.chat_context_routes(responder, None)
            .map_or_else(Vec::new, |routes| {
                routes.sources.into_iter().map(|(id, _, _)| id).collect()
            })
    }

    /// The responder's route and the sources to ask, among the peers `previewed` (all
    /// when `None`): picked before the limit, so a peer that connected after the preview
    /// can't take the place of one it showed.
    fn chat_context_routes(
        &self,
        responder: Option<EndpointId>,
        previewed: Option<&[EndpointId]>,
    ) -> Option<ContextRoutes> {
        self.inner.with_chat_allowlist(|allowed| {
            let peers = self.inner.peers.lock().unwrap();
            let expected = if let Some(id) = responder {
                let peer = peers.get(&id).filter(|p| allowed(&id) && live_context(p))?;
                Some((id, peer.conn_id))
            } else {
                None
            };
            let mut sources = peers
                .iter()
                .filter(|(id, peer)| allowed(id) && live_context(peer))
                .filter(|(id, _)| previewed.is_none_or(|shown| shown.contains(id)))
                .filter_map(|(id, peer)| Some((*id, peer.conn_id, peer.context_conn.clone()?)))
                .collect::<Vec<_>>();
            sources.sort_unstable_by_key(|(id, _, _)| *id);
            sources.truncate(context::MAX_SOURCES);
            Some(ContextRoutes { expected, sources })
        })
    }

    /// One-shot context only: never sent to the responder, an executor, or a task's store.
    pub(crate) async fn lookup_chat_context(
        &self,
        question: &str,
        responder: Option<EndpointId>,
        previewed: Option<&[EndpointId]>,
    ) -> Vec<(EndpointId, context::Hit)> {
        let Some(query) = context::Query::new(question) else {
            return Vec::new();
        };
        let Some(ContextRoutes { expected, sources }) =
            self.chat_context_routes(responder, previewed)
        else {
            return Vec::new();
        };
        let mut lookups = tokio::task::JoinSet::new();
        for (id, conn_id, conn) in sources {
            let inner = self.inner.clone();
            let query = query.clone();
            lookups.spawn(async move {
                let hits = tokio::time::timeout(context::TIMEOUT, async {
                    let (mut send, mut recv) = conn.open_bi().await?;
                    context::send_frame(&mut send, &responder).await?;
                    let ready: bool = context::read_frame(&mut recv).await?;
                    if !ready || !inner.context_route_is_live((id, conn_id), expected) {
                        return anyhow::Ok(Vec::new());
                    }
                    context::send_frame(&mut send, &query).await?;
                    context::read_frame::<Vec<context::Hit>>(&mut recv).await
                })
                .await;
                (
                    id,
                    conn_id,
                    hits.ok().and_then(Result::ok).unwrap_or_default(),
                )
            });
        }
        let mut hits = Vec::new();
        while let Some(joined) = lookups.join_next().await {
            if let Ok((id, conn_id, found)) = joined {
                hits.extend(
                    found
                        .into_iter()
                        .take(context::MAX_EXCERPTS)
                        .filter_map(|hit| {
                            let score = hit.score(&query);
                            (score > 0).then_some((score, id, conn_id, hit))
                        }),
                );
            }
        }
        hits.sort_unstable_by(|(left, id, _, first), (right, peer, _, second)| {
            right.cmp(left).then_with(|| {
                (id, &first.share, &first.file, first.line).cmp(&(
                    peer,
                    &second.share,
                    &second.file,
                    second.line,
                ))
            })
        });
        hits.into_iter()
            .filter(|(_, id, conn_id, _)| {
                self.inner.context_route_is_live((*id, *conn_id), expected)
            })
            .take(context::MAX_EXCERPTS)
            .map(|(_, id, _, hit)| (id, hit))
            .collect()
    }

    /// Connected peers that can take a task without fitting an explicit effort.
    pub(crate) fn exact_effort_peers(&self) -> HashSet<EndpointId> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, p)| p.exact_effort.then_some(*id))
            .collect()
    }

    /// Connected peers that run turns of this agent's lead sessions.
    pub(crate) fn lead_turn_peers(&self) -> HashSet<EndpointId> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, p)| p.lead_turns.then_some(*id))
            .collect()
    }

    /// Connected peers that run their folders' checks on demand.
    pub fn check_run_peers(&self) -> HashSet<EndpointId> {
        self.inner
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, p)| p.check_runs.then_some(*id))
            .collect()
    }

    /// Delegates an LLM task to a connected peer and waits for its result.
    /// Fails if the peer doesn't serve the provider, refuses the task, its checks
    /// fail, or it disconnects.
    pub async fn delegate(&self, peer: EndpointId, task: LlmTask) -> Result<String> {
        let delivered = self.delegate_verified(peer, task).await?;
        if delivered.ok {
            Ok(delivered.output)
        } else {
            Err(anyhow!("{}", delivered.output))
        }
    }

    /// Delegates a task and returns everything the peer sent back, including its
    /// signed evidence, whether the task succeeded or not. Errs only if there is no
    /// result (not connected, refused before running, disconnected).
    pub async fn delegate_verified(&self, peer: EndpointId, task: LlmTask) -> Result<Delivered> {
        self.send_task(peer, task, None)?.finish(|_| {}).await
    }

    /// Sends `peer` a task now (so it counts as this agent's work for it at once) and
    /// returns its [`Delegation`], to wait for the result and progress. `origin` says
    /// what it is part of. Fails if not connected, or the peer doesn't serve the
    /// task's provider (a team step needs none).
    pub fn send_task(
        &self,
        peer: EndpointId,
        task: LlmTask,
        origin: Option<Origin>,
    ) -> Result<Delegation> {
        self.send_task_with(peer, task, origin, None)
    }

    /// Sends `peer` a turn of a lead session (`task.lead`), as [`Agent::send_task`] does, and
    /// returns with its [`Delegation`] the calls its model makes to the lead tools: this agent
    /// runs each under the session's rules and answers it. Calls stop when the delegation
    /// ends or is dropped. Fails if `peer` doesn't run lead turns.
    pub fn send_lead_turn(
        &self,
        peer: EndpointId,
        task: LlmTask,
        origin: Option<Origin>,
    ) -> Result<(Delegation, mpsc::UnboundedReceiver<LeadCall>)> {
        ensure!(task.lead.is_some(), "a lead turn names its session");
        let (calls, received) = mpsc::unbounded_channel();
        let delegation = self.send_task_with(peer, task, origin, Some(calls))?;
        Ok((delegation, received))
    }

    fn send_task_with(
        &self,
        peer: EndpointId,
        mut task: LlmTask,
        origin: Option<Origin>,
        lead: Option<mpsc::UnboundedSender<LeadCall>>,
    ) -> Result<Delegation> {
        let work = self
            .inner
            .upgrades
            .work
            .clone()
            .try_read_owned()
            .map_err(|_| anyhow!("{}", peer_upgrade::UPGRADING))?;
        ensure!(!self.standby(), "{}", peer_control::STANDBY);
        if !is_plan_step(origin.as_ref()) {
            self.inner.controls.admit_new_work()?;
        }
        let task_id = self.inner.new_task_id();
        let (reply, rx) = oneshot::channel();
        let (progress_tx, progress) = mpsc::unbounded_channel();
        // A question follows the saved allowlist too, as chat does; the live one stays
        // locked through the send.
        if task.question_only && !self.inner.with_chat_allowlist(|allowed| allowed(&peer)) {
            bail!("That responder is unavailable. Context is unavailable.");
        }
        let trust = self.inner.trust.lock().unwrap();
        let entry = trust.get(&peer);
        if task.question_only && entry.is_none() {
            bail!("That responder is unavailable. Context is unavailable.");
        }
        let peers = self.inner.peers.lock().unwrap();
        if self.standby() {
            return Err(self.work_stopped());
        }
        let Some(handle) = peers.get(&peer) else {
            if let Some(paused) =
                entry.and_then(|p| pause::peer_pause(&p.name, p.paused, None, false, None))
            {
                return Err(paused.into());
            }
            return Err(PeerGone(format!("not connected to {}", peer.fmt_short())).into());
        };
        if let Some(paused) = handle.pause(entry.is_some_and(|p| p.paused)) {
            return Err(paused.into());
        }
        if task.runs_model() && !handle.capabilities.contains(&task.provider) {
            bail!("{} does not serve {}", handle.name, task.provider);
        }
        if task.question_only && !live_context(handle) {
            bail!("This responder cannot answer chat questions safely. Context is unavailable.");
        }
        if task.exact_effort && !handle.exact_effort {
            bail!(
                "{} can't take an exact reasoning effort. Use its default or update it.",
                handle.name
            );
        }
        if task.lead.is_some() && !handle.lead_turns {
            bail!(
                "{} doesn't run lead turns: update it to a newer Proofkin",
                handle.name
            );
        }
        if task.check_run.is_some() && !handle.check_runs {
            bail!(
                "{} doesn't run checks on demand: update it to a newer Proofkin",
                handle.name
            );
        }
        self.name_pull_retry_profile(&mut task);
        let request = Message::TaskRequest {
            task_id,
            task: Box::new(task),
            origin,
        };
        if let Some(calls) = lead {
            self.inner.lead.expect(task_id, peer, calls);
        }
        self.inner.pending.lock().unwrap().insert(
            task_id,
            PendingTask {
                peer,
                _work: Some(work),
                reply,
                request: Some(request.clone()),
                progress: Some(progress_tx),
                rejoining: false,
            },
        );
        if handle.tx.send(request).is_err() {
            self.inner.pending.lock().unwrap().remove(&task_id);
            self.inner.lead.end(task_id);
            return Err(PeerGone(format!("connection to {} closed", handle.name)).into());
        }
        Ok(Delegation {
            guard: CancelOnDrop {
                inner: self.inner.clone(),
                peer,
                task_id,
                armed: true,
            },
            reply: rx,
            progress,
            pause: None,
        })
    }

    /// Waits for the reply to `task_id`; dropping this future withdraws the request.
    async fn await_reply(
        &self,
        peer: EndpointId,
        task_id: u64,
        rx: oneshot::Receiver<Result<Delivered, String>>,
    ) -> Result<Delivered> {
        // Dropping this future (e.g. the user cancels) tells the peer to stop the task.
        let mut guard = CancelOnDrop {
            inner: self.inner.clone(),
            peer,
            task_id,
            armed: true,
        };
        let result = rx.await;
        guard.armed = false;
        reply_result(result)
    }

    /// Asks a team member (a connected peer, or with `None` this agent's own user) to
    /// approve something, and waits for the signed answer (`ok` = approved).
    pub async fn request_approval(
        &self,
        peer: Option<EndpointId>,
        title: &str,
        text: &str,
    ) -> Result<Delivered> {
        self.request_approval_with(peer, title, text, BTreeMap::new())
            .await
    }

    /// Like [`Agent::request_approval`], with what the approver can preview before
    /// answering: the UX prototype, review decks and design documents, by path in the
    /// project (see [`crate::preview`]).
    pub async fn request_approval_with(
        &self,
        peer: Option<EndpointId>,
        title: &str,
        text: &str,
        preview: BTreeMap<String, String>,
    ) -> Result<Delivered> {
        let task_id = self.inner.new_task_id();
        let ask = ApprovalAsk {
            title: title.to_owned(),
            text: text.to_owned(),
            preview,
            changes: false,
        };
        self.request_approval_as(peer, task_id, &ask).await
    }

    /// Asks for approval `ask` as request `task_id` (see [`Agent::new_task_id`]): a plan
    /// run keeps it, to wait for the same request again after a restart (the approver
    /// keeps one request per id, so it isn't asked twice).
    pub async fn request_approval_as(
        &self,
        peer: Option<EndpointId>,
        task_id: u64,
        ask: &ApprovalAsk,
    ) -> Result<Delivered> {
        self.ask_approval(peer, task_id, ask, false, None, None)
            .await
    }

    /// Waits again for approval request `task_id`, which a plan run of this agent sent
    /// before it restarted (see [`crate::plan::Resume`]): it is asked again, of an
    /// approver not connected yet when it connects; it fails if the approver isn't back
    /// within the task grace.
    pub async fn rejoin_approval(
        &self,
        peer: Option<EndpointId>,
        task_id: u64,
        ask: &ApprovalAsk,
    ) -> Result<Delivered> {
        self.ask_approval(peer, task_id, ask, true, None, None)
            .await
    }

    pub(crate) async fn ask_approval(
        &self,
        peer: Option<EndpointId>,
        task_id: u64,
        ask: &ApprovalAsk,
        rejoin: bool,
        steps: Option<ApprovalSteps>,
        review: Option<crate::signoff::Review>,
    ) -> Result<Delivered> {
        ensure!(!self.standby(), "{}", peer_control::STANDBY);
        self.inner.reserve_task_id(task_id);
        let (reply, rx) = oneshot::channel();
        let me = self.id();
        let target = peer.unwrap_or(me);
        let request = (target != me).then(|| Message::ApprovalRequest {
            task_id,
            title: ask.title.clone(),
            text: ask.text.clone(),
            preview: ask.preview.clone(),
            prototype: BTreeMap::new(),
            changes: ask.changes,
        });
        self.inner.pending.lock().unwrap().insert(
            task_id,
            PendingTask {
                peer: target,
                _work: None,
                reply,
                request: request.clone(),
                progress: None,
                rejoining: false,
            },
        );
        let local = if target == me {
            let id = self.inner.add_approval(
                me,
                self.inner.name.clone(),
                task_id,
                ask.clone(),
                steps.clone(),
            );
            if id.is_none() {
                self.inner.pending.lock().unwrap().remove(&task_id);
                bail!("there are already {MAX_OPEN_APPROVALS} open approval requests");
            }
            id
        } else {
            let sent = self
                .inner
                .peers
                .lock()
                .unwrap()
                .get(&target)
                .map(|h| request.clone().is_some_and(|r| h.tx.send(r).is_ok()));
            if rejoin {
                // Not connected yet: it goes out when the approver connects.
                self.inner.give_up_unless_back(target, task_id, false);
            } else if sent != Some(true) {
                self.inner.pending.lock().unwrap().remove(&task_id);
                return Err(PeerGone(format!("not connected to {}", target.fmt_short())).into());
            }
            None
        };
        let reply = self.await_reply(target, task_id, rx);
        if let (Some(id), Some(steps), Some(review)) = (local, steps, review) {
            self.await_plan_approval(id, &review, ask, &steps, reply)
                .await
        } else {
            reply.await
        }
    }

    async fn await_plan_approval(
        &self,
        id: u64,
        review: &crate::signoff::Review,
        ask: &ApprovalAsk,
        steps: &ApprovalSteps,
        reply: impl Future<Output = Result<Delivered>>,
    ) -> Result<Delivered> {
        tokio::pin!(reply);
        let mut setting = self.inner.delegate_signoffs.lock().unwrap().subscribe();
        let mut just_asked = true;
        loop {
            match self.reload_delegate_setting(&review.profile) {
                Ok((profile, observed)) => {
                    setting = observed;
                    if profile.config.delegate_signoffs {
                        tokio::select! {
                            biased;
                            result = &mut reply => return result,
                            result = self.review_approval(id, review, ask, steps, profile) => {
                                match result {
                                    Ok(()) => return reply.await,
                                    Err(error) => self.approval_review_failed(id, review, &error),
                                }
                            }
                        }
                    } else if just_asked {
                        self.set_approval_review_reason(
                            id,
                            Some("delegated sign-offs were off when this was asked".to_owned()),
                        );
                    }
                }
                Err(error) => self.approval_review_failed(id, review, &error),
            }
            just_asked = false;
            // An answer ends this wait; withdrawing the request drops both futures.
            tokio::select! {
                biased;
                result = &mut reply => return result,
                changed = setting.changed() => {
                    if changed.is_err() {
                        return reply.await;
                    }
                }
            }
        }
    }

    async fn review_approval(
        &self,
        id: u64,
        review: &crate::signoff::Review,
        ask: &ApprovalAsk,
        steps: &ApprovalSteps,
        profile: crate::profile::Profile,
    ) -> Result<()> {
        if !self.set_approval_review_reason(id, None) {
            // The owner took the request before the review could start.
            return Ok(());
        }
        let input = review.prepare(ask, steps)?;
        let verdict = review
            .verdict(profile, self.review_executor(), input, ask.changes)
            .await?;
        let (fresh, _) = self.reload_delegate_setting(&review.profile)?;
        if !fresh.config.delegate_signoffs {
            bail!("delegated sign-offs were turned off during the review");
        }
        self.answer_as(id, verdict.answer, &verdict.note, Some((review, &verdict)))
            .await
    }

    pub(crate) fn review_executor(&self) -> Option<&dyn Executor> {
        self.inner.executor.as_deref()
    }

    fn approval_review_failed(
        &self,
        id: u64,
        review: &crate::signoff::Review,
        error: &anyhow::Error,
    ) {
        let task_id = self
            .inner
            .approvals
            .lock()
            .unwrap()
            .get(&id)
            .map(|approval| approval.task_id);
        let Some(task_id) = task_id else {
            return;
        };
        let reason = review
            .record_failure(error, self.name(), &self.id(), task_id)
            .unwrap_or_else(|| {
                let reason = crate::redact::redact(&format!("{error:#}")).0;
                crate::plan::cut_text(&crate::runs::one_line(&reason), 300)
            });
        self.set_approval_review_reason(id, Some(reason));
    }

    fn set_approval_review_reason(&self, id: u64, reason: Option<String>) -> bool {
        let mut approvals = self.inner.approvals.lock().unwrap();
        let Some(approval) = approvals.get_mut(&id) else {
            return false;
        };
        if approval.info.delegation_error != reason {
            approval.info.delegation_error = reason.clone();
            let _ = self
                .inner
                .events
                .send(Event::ApprovalReviewChanged { id, reason });
        }
        true
    }

    fn name_pull_retry_profile(&self, task: &mut LlmTask) {
        if let Some(ask) = &mut task.pull_request
            && let Some(profile) = &self.inner.pull_retries
        {
            ask.retry_profile = Some(profile.name.clone());
        }
    }

    /// Waits again for task `task_id`, which this agent gave `peer` before it restarted
    /// (see [`crate::plan::Resume`]): the same request goes to `peer` again, now or when
    /// it connects, and `peer` answers it as a re-sent request: it goes on with the task
    /// if it is still running it, sends the result it kept if it is done, or runs it if
    /// it has neither. Plan steps wait for the peer for the longer, awake-time grace.
    pub fn rejoin_task(
        &self,
        peer: EndpointId,
        task_id: u64,
        mut task: LlmTask,
        origin: Option<Origin>,
    ) -> Delegation {
        self.name_pull_retry_profile(&mut task);
        self.inner.reserve_task_id(task_id);
        let (reply, rx) = oneshot::channel();
        let (progress_tx, progress) = mpsc::unbounded_channel();
        let mut delegation = Delegation {
            guard: CancelOnDrop {
                inner: self.inner.clone(),
                peer,
                task_id,
                armed: false,
            },
            reply: rx,
            progress,
            pause: None,
        };
        let work = match self.try_work_in_progress() {
            Ok(work) => work,
            Err(error) => {
                let _ = reply.send(Err(error.to_string()));
                return delegation;
            }
        };
        let plan_step = is_plan_step(origin.as_ref());
        let request = Message::TaskRequest {
            task_id,
            task: Box::new(task),
            origin,
        };
        let peers = self.inner.peers.lock().unwrap();
        if self.standby() {
            let _ = reply.send(Err(self.work_stopped().to_string()));
            return delegation;
        }
        let handle = peers.get(&peer);
        let rejoining = plan_step && handle.is_none();
        self.inner.pending.lock().unwrap().insert(
            task_id,
            PendingTask {
                peer,
                _work: Some(work),
                reply,
                request: Some(request.clone()),
                progress: Some(progress_tx),
                rejoining,
            },
        );
        if let Some(handle) = handle {
            let _ = handle.tx.send(request);
        }
        drop(peers);
        if rejoining || !plan_step {
            self.inner.give_up_unless_back(peer, task_id, plan_step);
        }
        delegation.guard.armed = true;
        delegation
    }

    /// A new id for a task or approval request (see [`Agent::request_approval_as`]).
    pub fn new_task_id(&self) -> u64 {
        self.inner.new_task_id()
    }

    pub(crate) fn sign_evidence(&self, evidence: Evidence, output: &str) -> Evidence {
        evidence.sign(output, self.inner.endpoint.secret_key())
    }

    /// Leaves task (or approval request) `task_id` running when this agent stops,
    /// instead of cancelling it: a plan run waits for it again after a restart (see
    /// [`Agent::rejoin_task`]). Its peer keeps a plan step for up to 24 h without this
    /// agent, or an ordinary task or approval request for the task grace.
    pub fn keep_on_exit(&self, task_id: u64) {
        self.inner.kept.lock().unwrap().insert(task_id);
    }

    /// Approval requests waiting for this agent's user.
    pub fn approvals(&self) -> Vec<ApprovalInfo> {
        let mut approvals: Vec<ApprovalInfo> = self
            .inner
            .approvals
            .lock()
            .unwrap()
            .values()
            .map(|a| a.info.clone())
            .collect();
        approvals.extend(
            self.inner
                .pull_approvals
                .lock()
                .unwrap()
                .values()
                .map(|p| p.info.clone()),
        );
        approvals.sort_by_key(|a| a.id);
        approvals
    }

    /// Says in the activity ([`Event::NoticeFailed`]) that the notice of the sign-off titled
    /// `title` couldn't be sent, and why.
    pub fn notice_failed(&self, title: &str, error: &str) {
        let _ = self.inner.events.send(Event::NoticeFailed {
            title: title.to_owned(),
            error: error.to_owned(),
        });
    }

    /// The preview site of what came with open approval request `id`, if anything.
    pub fn approval_preview(&self, id: u64) -> Option<crate::preview::Files> {
        let sources = self
            .inner
            .approvals
            .lock()
            .unwrap()
            .get(&id)
            .map(|a| a.preview.clone())?;
        crate::preview::label(&sources).map(|_| crate::preview::site(&sources))
    }

    /// The earlier work shown only for an open, local plan sign-off.
    pub(crate) fn approval_steps(&self, id: u64) -> Option<ApprovalSteps> {
        self.inner
            .approvals
            .lock()
            .unwrap()
            .get(&id)
            .and_then(|a| a.steps.clone())
    }

    pub(crate) fn report_automatic_merge(&self, text: String) {
        let _ = self.inner.events.send(Event::AutomaticMerge { text });
    }

    /// Says in the activity when GitHub's rate limit for `user`'s token on `host` runs low
    /// or out, once until it resets (see [`crate::github::rate_limit`]).
    pub(crate) fn report_github_rate(&self, host: &str, user: &str) {
        if let Some(text) = crate::github::rate_limit::low_notice(host, user) {
            let _ = self.inner.events.send(Event::GithubRateLow { text });
        }
    }

    /// Audits a merge hold or release and says it in the activity (#1125).
    pub fn report_merge_hold(
        &self,
        profile: &crate::Profile,
        record: &crate::audit::MergeHoldRecord,
    ) {
        crate::audit::AuditLog::new(profile.audit_path()).record_merge_hold(record);
        let _ = self.inner.events.send(Event::MergeHold {
            text: record.text(),
        });
    }

    /// Asks the connected peer `peer` (its endpoint ID) to merge the base branch into the
    /// pull request of the step it runs as task `task_id`; false if it isn't connected.
    pub(crate) fn ask_pull_update(&self, peer: &str, task_id: u64) -> bool {
        let Ok(id) = peer.parse::<EndpointId>() else {
            return false;
        };
        self.inner
            .peers
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|handle| handle.tx.send(Message::PullUpdate { task_id }).is_ok())
    }

    /// Approves or rejects request `id`; the answer is signed with this agent's key.
    pub async fn answer_approval(&self, id: u64, approved: bool, note: &str) -> Result<()> {
        let answer = if approved {
            Answer::Approve
        } else {
            Answer::Reject
        };
        self.answer(id, answer, note).await
    }

    /// Answers approval request `id` (see [`Answer`]); the answer is signed with this
    /// agent's key. Asking for changes needs a note saying what to change, and a request
    /// that offers it.
    pub async fn answer(&self, id: u64, answer: Answer, note: &str) -> Result<()> {
        self.answer_as(id, answer, note, None).await
    }

    async fn answer_as(
        &self,
        id: u64,
        answer: Answer,
        note: &str,
        delegated: Option<(&crate::signoff::Review, &crate::signoff::Verdict)>,
    ) -> Result<()> {
        let note = note.trim();
        if let Some(answered) = self.answer_pull_approval(id, answer, note, delegated.is_some()) {
            return answered;
        }
        let request = {
            let mut approvals = self.inner.approvals.lock().unwrap();
            let request = approvals
                .get(&id)
                .ok_or_else(|| anyhow!("there is no open approval request {id}"))?;
            if delegated.is_some()
                && (request.requester != self.id()
                    || request.steps.is_none()
                    || answer == Answer::Reject)
            {
                bail!("the boss can't answer this sign-off for the owner");
            }
            if answer == Answer::Changes {
                if !request.info.changes {
                    bail!("request {id} can only be approved or rejected");
                }
                if note.is_empty() {
                    bail!("say what to change");
                }
            }
            approvals.remove(&id).expect("the request is still open")
        };
        let _ = self.inner.events.send(Event::ApprovalClosed { id });
        let approved = answer == Answer::Approve;
        let by = if delegated.is_some() {
            crate::signoff::DELEGATE
        } else {
            &self.inner.name
        };
        let output = format!(
            "{}{}{}",
            match answer {
                Answer::Approve => "Approved by ",
                Answer::Reject => "Rejected by ",
                Answer::Changes => CHANGES_ASKED,
            },
            by,
            if note.is_empty() {
                String::new()
            } else {
                format!(": {note}")
            }
        );
        let mut evidence = Evidence::new(
            EvidenceKind::Approval,
            &self.inner.name,
            self.id(),
            request.requester,
            request.task_id,
        );
        evidence.prompt_sha256 = sha256_hex(request.info.text.as_bytes());
        evidence.approved = Some(approved);
        let model = if let Some((review, verdict)) = delegated {
            evidence.delegated = true;
            evidence.provider = Some(verdict.task.provider);
            evidence.model = Some(verdict.model.clone());
            verdict.record(review, self.name(), &self.id(), request.task_id);
            let _ = self.inner.events.send(Event::ApprovalDelegated {
                title: request.info.title,
                provider: verdict.task.provider,
                model: verdict.model.clone(),
                output: output.clone(),
            });
            Some(verdict.model.clone())
        } else {
            None
        };
        let evidence = evidence.sign(&output, self.inner.endpoint.secret_key());
        if request.requester == self.id() {
            self.inner.complete_pending(
                &request.requester,
                request.task_id,
                Ok(Delivered {
                    ok: approved,
                    output,
                    evidence: Some(evidence),
                    patch: None,
                    verified: true,
                    refused: false,
                    stopped: None,
                    model,
                    usage: None,
                }),
            );
        } else {
            let msg = Message::TaskResult {
                task_id: request.task_id,
                ok: approved,
                output,
                evidence: Some(Box::new(evidence)),
                patch: None,
                refused: false,
                stopped: None,
                model: None,
                usage: None,
            };
            self.inner.deliver(request.requester, msg).await;
        }
        Ok(())
    }

    /// What allowlisted peers publish to this agent from their factories, by publisher, as
    /// they last said while connected.
    pub fn catalogs(&self) -> Vec<(EndpointId, Published)> {
        let trust = self.inner.trust.lock().unwrap();
        self.inner
            .catalogs
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, p)| {
                // Under the name the allowlist gives it now.
                let name = trust.get(id)?.name.clone();
                Some((*id, Published { name, ..p.clone() }))
            })
            .collect()
    }

    /// Asks connected peer `peer` for the bundle of release `version` of its agent `agent`,
    /// and waits at most `timeout` for it. Fails with the peer's reason if it doesn't send
    /// it (it doesn't publish it to this agent, it is too big, it doesn't verify there).
    pub async fn request_bundle(
        &self,
        peer: EndpointId,
        agent: &str,
        version: &str,
        timeout: Duration,
    ) -> Result<crate::protocol::Bundle> {
        let tx = self
            .inner
            .peers
            .lock()
            .unwrap()
            .get(&peer)
            .map(|h| h.tx.clone())
            .ok_or_else(|| anyhow!("{} isn't connected", peer.fmt_short()))?;
        let request_id = self.new_task_id();
        let (reply, answer) = oneshot::channel();
        self.inner
            .bundles
            .lock()
            .unwrap()
            .insert(request_id, BundleWait { peer, reply });
        let sent = tx.send(Message::BundleRequest {
            request_id,
            agent: agent.to_owned(),
            version: version.to_owned(),
        });
        let answered = match sent {
            Ok(()) => tokio::time::timeout(timeout, answer).await.ok(),
            Err(_) => None,
        };
        self.inner.bundles.lock().unwrap().remove(&request_id);
        match answered {
            Some(Ok(Ok(bundle))) => Ok(bundle),
            Some(Ok(Err(why))) => Err(anyhow!("{why}")),
            _ => Err(anyhow!(
                "no bundle came from {} in {}s",
                peer.fmt_short(),
                timeout.as_secs()
            )),
        }
    }

    /// Sends connected peers their catalog when what this agent's owner publishes changed;
    /// [`Self::watch_catalog`] does it every so often.
    pub fn refresh_catalog(&self) {
        self.inner.refresh_catalog();
    }

    /// Looks every `every` at what this agent's owner publishes (it can change in the web
    /// UI or with the command line), and sends connected peers their catalog when it
    /// changed.
    pub fn watch_catalog(&self, every: Duration) {
        let inner = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                let Some(inner) = inner.upgrade() else {
                    return;
                };
                if *inner.shutdown.borrow() {
                    return;
                }
                let refreshed = inner.clone();
                let _ = tokio::task::spawn_blocking(move || refreshed.refresh_catalog()).await;
            }
        });
    }

    pub(crate) fn keep_awake(&self) -> Option<&crate::keep_awake::Keeper> {
        self.inner.keep_awake.as_ref()
    }

    /// Tracks a plan from launch through saving its results, even while it waits on peers.
    pub fn plan_in_progress(&self) -> crate::keep_awake::WorkGuard {
        crate::keep_awake::WorkGuard::start(self.keep_awake(), crate::keep_awake::Kind::Plan)
    }

    /// Resolves when this agent stops accepting work, including in its web UI.
    pub(crate) async fn wait_stopped(&self) {
        let mut shutdown = self.inner.shutdown.subscribe();
        let _ = shutdown.wait_for(|stopped| *stopped).await;
    }

    /// Stops accepting peers, closes every connection and the endpoint. Peers learn
    /// first: the tasks this agent gave them are cancelled unless kept for restart,
    /// and those it was running for them stop (reported as not done here, so another
    /// worker may take them).
    pub async fn shutdown(&self) {
        let served = self.inner.stop_serving();
        let said = !self.standby() && self.inner.cancel_delegations_on_shutdown();
        // Served tasks publish their results only after their workspaces are clear.
        self.inner.wait_for_served_tasks().await;
        if self.standby() || said || served || *self.inner.upgrades.restarting.borrow() {
            // Let the connections' writers send it before they close.
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if let Some(keeper) = self.keep_awake() {
            keeper.stop();
        }
        for peer in self.inner.peers.lock().unwrap().values() {
            peer.close.notify_one();
        }
        self.inner.endpoint.close().await;
    }
}

async fn accept_loop(inner: Arc<Inner>, invites: Option<crate::invite::Acceptor>) {
    let mut shutdown = inner.shutdown.subscribe();
    loop {
        let incoming = tokio::select! {
            incoming = inner.endpoint.accept() => incoming,
            _ = shutdown.wait_for(|stopped| *stopped) => return,
        };
        let Some(incoming) = incoming else { return };
        let inner = inner.clone();
        let invites = invites.clone();
        tokio::spawn(async move {
            let Ok(conn) = incoming.await else { return };
            if conn.alpn() == crate::keys::ALPN {
                // Successor statements and revocations: any key may send them, and what
                // they change their signatures decide (see `Inner::apply_key_request`).
                let apply = inner.clone();
                crate::keys::serve(conn, &inner.key_rate, move |from, request| {
                    apply.apply_key_request(from, request)
                })
                .await;
                return;
            }
            if conn.alpn() == crate::invite::ALPN {
                if let Some(invites) = invites
                    && !inner.controls.is_standby()
                {
                    invites
                        .accept(conn, move |profile, id, secret| {
                            crate::invite::redeem(profile, &inner.trust, id, secret)
                        })
                        .await;
                }
                return;
            }
            let id = conn.remote_id();
            if !inner.admit_connection(id) {
                conn.close(1u32.into(), b"not on allowlist");
                return;
            }
            let Ok((send, recv)) = conn.accept_bi().await else {
                return;
            };
            let _ = run_connection(inner, conn, send, recv, None).await;
        });
    }
}

// Boxed because dial -> run_connection -> (gossip) dial is recursive.
fn dial(inner: Arc<Inner>, addr: EndpointAddr) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
    dial_with(inner, addr, false)
}

/// Dials `addr`; with `force`, even if already connected (the simultaneous-dial
/// tie-break then keeps one of the two connections).
fn dial_with(
    inner: Arc<Inner>,
    addr: EndpointAddr,
    force: bool,
) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> {
    Box::pin(async move {
        if *inner.shutdown.borrow() {
            bail!("agent is shut down");
        }
        let id = addr.id;
        if id == inner.endpoint.id() || (!force && inner.peers.lock().unwrap().contains_key(&id)) {
            return Ok(());
        }
        if !inner.is_trusted(&id) {
            bail!("{id} is not on the allowlist; add it with: proofkin peers allow <ticket-or-id>");
        }
        ensure!(
            !inner.controls.is_standby() || inner.allows_peer_control(&id),
            "{}",
            peer_control::STANDBY
        );
        let Some(dialing) = Dialing::begin(&inner, id) else {
            return Ok(());
        };
        inner.present_successors(&addr).await;
        let (conn, send, recv) = async {
            let conn = inner.endpoint.connect(addr, ALPN).await?;
            let (send, recv) = conn.open_bi().await?;
            anyhow::Ok((conn, send, recv))
        }
        .await
        .with_context(|| format!("connecting to {}", id.fmt_short()))?;
        tokio::spawn(async move {
            let _ = run_connection(inner, conn, send, recv, Some(dialing)).await;
        });
        Ok(())
    })
}

#[cfg(test)]
struct ContextReleasePause {
    searched: oneshot::Sender<usize>,
    release: oneshot::Receiver<()>,
}

enum Registration {
    New,
    Replaced,
    Rejected,
}

struct ContextRoutes {
    expected: Option<(EndpointId, u64)>,
    sources: Vec<(EndpointId, u64, Connection)>,
}

fn live_context(peer: &PeerHandle) -> bool {
    !peer.tx.is_closed()
        && peer
            .context_conn
            .as_ref()
            .is_some_and(|conn| conn.close_reason().is_none())
}

impl Inner {
    fn context_route_is_live(
        &self,
        source: (EndpointId, u64),
        responder: Option<(EndpointId, u64)>,
    ) -> bool {
        self.with_chat_allowlist(|allowed| {
            let peers = self.peers.lock().unwrap();
            let live = |(id, seq): (EndpointId, u64)| {
                allowed(&id)
                    && peers
                        .get(&id)
                        .is_some_and(|peer| peer.conn_id == seq && live_context(peer))
            };
            live(source) && responder.is_none_or(live)
        })
    }

    /// Holds the live grants and connection stable through `use_roots`, which may
    /// write a response. Saved grants are re-read on each check, including at release.
    fn with_context_roots<T>(
        &self,
        requester: EndpointId,
        responder: Option<EndpointId>,
        conn_id: u64,
        use_roots: impl FnOnce(context::Roots) -> T,
    ) -> T {
        let trust = self.trust.lock().unwrap();
        let shares = self.shares.lock().unwrap();
        let peers = self.peers.lock().unwrap();
        if self.controls.is_standby()
            || !peers
                .get(&requester)
                .is_some_and(|peer| peer.conn_id == conn_id && live_context(peer))
        {
            return use_roots(context::Roots::new());
        }
        let source = self.endpoint.id();
        let mut roots = context::authorized_roots(&trust, &shares, source, requester, responder);
        if !roots.is_empty()
            && let Some(profile) = &self.chat_context_profile
        {
            let (Ok(trust), Ok(shares)) = (profile.trust(), profile.shares()) else {
                return use_roots(context::Roots::new());
            };
            let saved = context::authorized_roots(&trust, &shares, source, requester, responder);
            roots.retain(|name, path| saved.get(name) == Some(path));
        }
        // A linked repository's folder only for those whose GitHub accounts may read it.
        if !roots.is_empty()
            && let Some(access) = &self.repo_access
        {
            let Ok(repos) = self.read_linked_repos() else {
                return use_roots(context::Roots::new());
            };
            let trust = access.trust_now(&trust);
            let checks = access.checks();
            let readers: Vec<EndpointId> = std::iter::once(requester)
                .chain(responder.filter(|id| *id != source && *id != requester))
                .collect();
            roots.retain(|name, _| {
                shares.get(name).is_some_and(|share| {
                    readers.iter().all(|reader| {
                        access
                            .standing(&checks, &trust, reader, share, &repos)
                            .readable()
                    })
                })
            });
        }
        use_roots(roots)
    }

    async fn serve_context(
        self: Arc<Self>,
        requester: EndpointId,
        conn_id: u64,
        mut send: SendStream,
        mut recv: RecvStream,
        slot: OwnedSemaphorePermit,
    ) -> Result<()> {
        let responder: Option<EndpointId> = context::read_frame(&mut recv).await?;
        let inner = self.clone();
        let (roots, slot) = tokio::task::spawn_blocking(move || {
            let mut roots =
                inner.with_context_roots(requester, responder, conn_id, std::convert::identity);
            roots.retain(|_, path| context::publication_dir(path).is_some());
            (roots, slot)
        })
        .await?;
        context::send_frame(&mut send, &!roots.is_empty()).await?;
        if roots.is_empty() {
            send.finish()?;
            return Ok(());
        }
        let query: context::Query = context::read_frame(&mut recv).await?;
        anyhow::ensure!(query.valid(), "invalid context query");

        let inner = self.clone();
        let (roots, hits, current, _slot) = tokio::task::spawn_blocking(move || {
            let mut allowed =
                inner.with_context_roots(requester, responder, conn_id, std::convert::identity);
            allowed.retain(|name, path| roots.get(name) == Some(path));
            let hits = context::search(&allowed, &query);
            let current =
                inner.with_context_roots(requester, responder, conn_id, std::convert::identity);
            (allowed, hits, current, slot)
        })
        .await?;
        let hits: Vec<_> = hits
            .into_iter()
            .filter(|hit| {
                current
                    .get(&hit.share)
                    .is_some_and(|path| roots.get(&hit.share) == Some(path))
            })
            .collect();
        let bytes = context::frame(&hits)?;
        #[cfg(test)]
        {
            let pause = self.context_before_release.lock().unwrap().take();
            if let Some(pause) = pause {
                let _ = pause.searched.send(hits.len());
                let _ = pause.release.await;
            }
        }
        let mut offset = 0;
        let released = poll_fn(|cx| {
            self.with_context_roots(requester, responder, conn_id, |latest| {
                // If backpressured, validate again before writing any more of the frame.
                if hits
                    .iter()
                    .any(|hit| latest.get(&hit.share) != roots.get(&hit.share))
                {
                    return Poll::Ready(anyhow::Ok(false));
                }
                while offset < bytes.len() {
                    let wrote =
                        std::task::ready!(Pin::new(&mut send).poll_write(cx, &bytes[offset..]))?;
                    if wrote == 0 {
                        return Poll::Ready(Err(anyhow!("context stream closed")));
                    }
                    offset += wrote;
                }
                Poll::Ready(Ok(true))
            })
        })
        .await?;
        if !released && offset == 0 {
            context::send_frame(&mut send, &Vec::<context::Hit>::new()).await?;
        }
        send.finish()?;
        Ok(())
    }

    /// The catalog `peer` gets: what this agent's owner publishes to it (nothing if it
    /// publishes nothing, or the peer isn't on the allowlist).
    fn catalog_for(&self, peer: &EndpointId) -> Vec<crate::protocol::CatalogItem> {
        let Some(publisher) = &self.publisher else {
            return Vec::new();
        };
        let entry = self.trust.lock().unwrap().get(peer).cloned();
        entry
            .map(|entry| publisher.entries_for(&entry))
            .unwrap_or_default()
    }

    /// Keeps what `peer` (`name` on the allowlist) says it publishes to this agent, checked
    /// (see [`crate::factory::catalog::clean`]); tells the application when it changed.
    fn received_catalog(
        &self,
        peer: EndpointId,
        name: &str,
        entries: Vec<crate::protocol::CatalogItem>,
    ) {
        let entries = crate::factory::catalog::clean(entries);
        let mut catalogs = self.catalogs.lock().unwrap();
        let same = catalogs
            .get(&peer)
            .is_some_and(|p| p.entries == entries && p.name == name);
        if same || (entries.is_empty() && !catalogs.contains_key(&peer)) {
            return;
        }
        let count = entries.len();
        if entries.is_empty() {
            catalogs.remove(&peer);
        } else {
            catalogs.insert(
                peer,
                Published {
                    name: name.to_owned(),
                    entries,
                    at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                },
            );
        }
        drop(catalogs);
        let _ = self.events.send(Event::Catalog {
            name: name.to_owned(),
            id: peer,
            entries: count,
        });
    }

    /// The bundle `peer` asks for, if this agent's owner publishes it to the peer, or why
    /// not (built off the async runtime: it reads and hashes the release's files).
    async fn bundle_for(
        &self,
        peer: EndpointId,
        agent: String,
        version: String,
    ) -> Result<crate::protocol::Bundle, String> {
        let entry = self.trust.lock().unwrap().get(&peer).cloned();
        let (Some(publisher), Some(entry)) = (self.publisher.clone(), entry) else {
            return Err(format!(
                "{} publishes no {agent} {version} to you",
                self.name
            ));
        };
        tokio::task::spawn_blocking(move || publisher.bundle_for(&entry, &agent, &version))
            .await
            .unwrap_or_else(|e| Err(format!("the bundle couldn't be made: {e}")))
    }

    /// Sends each connected peer its catalog when it changed since it was last sent.
    fn refresh_catalog(&self) {
        if self.publisher.is_none() {
            return;
        }
        let peers: Vec<(EndpointId, mpsc::UnboundedSender<Message>)> = self
            .peers
            .lock()
            .unwrap()
            .iter()
            .map(|(id, h)| (*id, h.tx.clone()))
            .collect();
        for (id, tx) in peers {
            let now = self.catalog_for(&id);
            let mut sent = self.catalog_sent.lock().unwrap();
            if sent.get(&id).is_some_and(|before| *before == now)
                || (now.is_empty() && !sent.contains_key(&id))
            {
                continue;
            }
            if tx
                .send(Message::Catalog {
                    entries: now.clone(),
                })
                .is_ok()
            {
                sent.insert(id, now);
            }
        }
    }

    /// Folders `peer` may run tasks in, by name and access (only if it may delegate
    /// and this agent serves model tasks, team plans or on-demand checks).
    fn shares_for(&self, peer: &EndpointId) -> Vec<ShareInfo> {
        if !self.serve_checks {
            return Vec::new();
        }
        let squads = self.squads();
        let own = self.own();
        let trust = self.trust.lock().unwrap();
        let Some(p) = trust
            .get(peer)
            .filter(|p| p.can_delegate && !p.shares.is_empty())
        else {
            return Vec::new();
        };
        // The allowlist the one rule of the owner's own reads, with the marks saved now.
        let now = self.trust_now(&trust);
        let repos = self
            .repos_path
            .as_deref()
            .map(crate::github::RepoStore::load)
            .transpose()
            .unwrap_or_else(|err| {
                eprintln!("could not read the repository links for shared folders: {err:#}");
                None
            })
            .unwrap_or_default();
        let mut shares = self.shares.lock().unwrap().visible_with_repos(
            &p.shares,
            p.access,
            &repos.repos,
            |server| crate::shares::mcp_usable_by(server, p, &now, &own, &squads),
        );
        // Another person's peer gets a linked repository's folder only as far as its GitHub
        // account may read and write the repository.
        if let Some(access) = &self.repo_access {
            let trust = &now;
            let checks = access.checks();
            let folders = self.shares.lock().unwrap();
            shares.retain_mut(|info| {
                let Some(share) = folders.get(&info.name) else {
                    return true;
                };
                match access.standing(&checks, trust, peer, share, &repos.repos) {
                    crate::repo_access::Standing::Suspended(_) => false,
                    crate::repo_access::Standing::ReadOnly => {
                        let read = p.access.min(Access::ReadOnly);
                        let name = std::slice::from_ref(&info.name);
                        if let Some(capped) = folders
                            .visible_with_repos(name, read, &repos.repos, |server| {
                                crate::shares::mcp_usable_by(server, p, trust, &own, &squads)
                            })
                            .pop()
                        {
                            *info = capped;
                        }
                        info.pull_requests = false;
                        info.pull_request_approval = false;
                        info.pull_request_takeover = false;
                        info.ci_checks.clear();
                        true
                    }
                    crate::repo_access::Standing::Granted
                    | crate::repo_access::Standing::Unchecked => true,
                }
            });
        }
        drop(trust);
        let toolchains = self.toolchains.lock().unwrap();
        let share_tools = self.share_tools.lock().unwrap();
        let repo_checks = self.repo_checks.lock().unwrap();
        for share in &mut shares {
            share.toolchain = toolchains.get(&share.name).cloned();
            share.tools = share_tools.get(&share.name).cloned().unwrap_or_default();
            share.github_check = repo_checks
                .get(&share.name)
                .filter(|(slug, _, _)| {
                    share
                        .repo_parts()
                        .is_some_and(|(_, linked)| linked == slug.as_str())
                })
                .map(|(_, _, check)| check.clone());
        }
        shares
    }

    /// Tells each connected peer the folders it may now use, and the repositories whose pull
    /// requests this agent reviews for it.
    fn send_shares(&self) {
        let ids: Vec<EndpointId> = self.peers.lock().unwrap().keys().copied().collect();
        for id in ids {
            let shares = self.shares_for(&id);
            let reviews = self.reviews_for(&id);
            if let Some(handle) = self.peers.lock().unwrap().get(&id) {
                let _ = handle.tx.send(Message::Shares { shares });
                let _ = handle.tx.send(Message::Reviews { reviews });
            }
        }
    }

    /// The linked repositories (none when this agent keeps no list of them). Unlike
    /// [`Inner::linked_repos`], a list it can't read is an error.
    fn read_linked_repos(&self) -> Result<Vec<crate::github::Repo>> {
        Ok(self
            .repos_path
            .as_deref()
            .map(crate::github::RepoStore::load)
            .transpose()?
            .unwrap_or_default()
            .repos)
    }

    /// The owner's own besides the allowlist's marks (see
    /// [`crate::trust::TrustStore::owns`]): as the profile has them now when this agent
    /// checks repository access, else as configured; for a digital worker, with its owner's
    /// agent.
    fn own(&self) -> crate::trust::Own {
        let mut own = self
            .repo_access
            .as_ref()
            .map_or_else(|| self.owners_own.clone(), |access| access.own());
        own.peers.extend(self.owner_id);
        own
    }

    /// The allowlist the one rule of the owner's own reads: `live`, with the marks and proofs
    /// the profile has saved now when this agent checks repository access (another process,
    /// like `proofkin peers own`, may have saved one since; see
    /// [`crate::repo_access::RepoAccess::trust_now`]).
    fn trust_now(&self, live: &TrustStore) -> TrustStore {
        match &self.repo_access {
            Some(access) => access.trust_now(live),
            None => live.clone(),
        }
    }

    /// Whether peer `id` is this agent's owner's own, not another person's: the one rule
    /// [`crate::trust::TrustStore::owns`] tells (#1325).
    fn owns_peer(&self, id: &EndpointId) -> bool {
        let own = self.own();
        let trust = self.trust_now(&self.trust.lock().unwrap());
        trust.owns(&own, id)
    }

    /// Before a task or pull request step from `id` runs in a folder shared with it that
    /// holds a linked repository: unless `id` is the owner's own, checks again that its
    /// GitHub account may still read the repository (and write it, for a pull request step)
    /// when the last check is more than an hour old (see
    /// [`crate::repo_access::RepoAccess::gate`]). A folder the check suspends leaves the
    /// peer's shares, with a feed item that says why.
    async fn check_repo_access(&self, id: &EndpointId, task: &LlmTask) -> Result<()> {
        let Some(access) = &self.repo_access else {
            return Ok(());
        };
        let trust = self.trust_now(&self.trust.lock().unwrap());
        let share_name = task.share.as_deref().unwrap_or(DATA_SHARE);
        // A folder not shared with it is refused when the task is admitted.
        let granted = trust
            .get(id)
            .is_some_and(|p| p.can_delegate && p.shares.iter().any(|s| s == share_name));
        if !granted || trust.owns(&self.own(), id) {
            return Ok(());
        }
        let Some(share) = self.shares.lock().unwrap().get(share_name).cloned() else {
            return Ok(());
        };
        let repos = self
            .read_linked_repos()
            .map_err(|e| anyhow!("{} couldn't read its linked repositories: {e:#}", self.name))?;
        let pull_request = task.pull_request.is_some();
        if let Err(refused) = access.gate(&trust, id, &share, &repos, pull_request).await {
            if let Some(text) = refused.suspended {
                let _ = self.events.send(Event::ShareSuspended { text });
                self.send_shares();
            }
            bail!("{}", refused.reason);
        }
        Ok(())
    }

    /// Once, after the upgrade that brought GitHub access checks: counts as the owner's own
    /// the peers that already had a linked repository's folder and that the owner hadn't
    /// marked as another person's, with a feed item that names them; then checks the folders
    /// already shared with other people's peers that hold a linked repository, and suspends
    /// those that fail with a feed item each (see
    /// [`crate::repo_access::RepoAccess::upgrade`]).
    async fn check_shares_after_upgrade(self: Arc<Self>) {
        let Some(access) = self.repo_access.clone() else {
            return;
        };
        let repos = match self.read_linked_repos() {
            Ok(repos) => repos,
            Err(e) => {
                eprintln!("could not read the linked repositories to check their shares: {e:#}");
                return;
            }
        };
        let trust = access.trust_now(&self.trust.lock().unwrap());
        let shares = self.shares.lock().unwrap().clone();
        match access.upgrade(&trust, &shares, &repos).await {
            Ok(upgraded) => {
                {
                    let mut trust = self.trust.lock().unwrap();
                    for id in &upgraded.own {
                        trust.set_own(id, true);
                    }
                }
                // Peers that connected meanwhile learn what the checks left them: a folder
                // kept, suspended, or read-only.
                self.send_shares();
                if let Some(text) = upgraded.counted {
                    let _ = self.events.send(Event::PeersCountedOwn { text });
                }
                for text in upgraded.suspended {
                    let _ = self.events.send(Event::ShareSuspended { text });
                }
            }
            Err(e) => eprintln!("could not check the shared linked repositories: {e:#}"),
        }
    }

    /// Measures the Rust toolchain of each shared folder whose checks run Cargo, and the other
    /// tools its checks need as [`AgentConfig::tool_path`] finds them (#1154): at start, when
    /// the folder's path, checks or worktrees change, and at most every
    /// [`crate::setup::TOOLCHAIN_EVERY`]. Peers learn what changed with their shares.
    async fn watch_toolchains(self: Arc<Self>) {
        if self.rust_tools.is_none() && self.tool_path.is_none() {
            return;
        }
        let mut shutdown = self.shutdown.subscribe();
        loop {
            let shares = self.shares.lock().unwrap().shares.clone();
            let due = self.toolchains.lock().unwrap().due(&shares, Instant::now());
            if !due.is_empty() {
                let (rust, path) = (self.rust_tools.clone(), self.tool_path.clone());
                let root = self.worktrees_dir.clone();
                let measured = tokio::task::spawn_blocking(move || {
                    due.into_iter()
                        .map(|share| {
                            let toolchain = rust.as_ref().and_then(|rust| {
                                crate::setup::share_toolchain(&**rust, &share, &root)
                            });
                            let tools = path
                                .as_deref()
                                .map(|path| crate::check_tools::share_tools(&share, path))
                                .unwrap_or_default();
                            (share, toolchain, tools)
                        })
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                let now = Instant::now();
                let changed = {
                    let mut toolchains = self.toolchains.lock().unwrap();
                    let mut share_tools = self.share_tools.lock().unwrap();
                    share_tools.retain(|name, _| shares.iter().any(|s| &s.name == name));
                    measured
                        .into_iter()
                        .fold(false, |changed, (share, toolchain, tools)| {
                            let rust_changed = toolchains.record(&share, now, toolchain);
                            let told = share_tools.insert(share.name.clone(), tools.clone());
                            rust_changed || told.unwrap_or_default() != tools || changed
                        })
                };
                if changed {
                    self.send_shares();
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(TOOLCHAIN_POLL) => {}
                _ = self.shares_changed.notified() => {}
                _ = shutdown.wait_for(|stopped| *stopped) => return,
            }
        }
    }

    /// Asks GitHub about each shared folder's linked repository with this agent's account
    /// (access, SAML single sign-on, IP allow list or conditional access, enterprise
    /// boundary): at start, within [`TOOLCHAIN_POLL`] of a folder being linked or shared,
    /// and again every [`GITHUB_CHECK_EVERY`]. Peers learn what changed with their shares,
    /// so they see what to fix before sending it work (#1205).
    async fn watch_github_policy(self: Arc<Self>) {
        let (Some(policy), Some(path)) = (self.github_policy.clone(), self.repos_path.clone())
        else {
            return;
        };
        let mut shutdown = self.shutdown.subscribe();
        loop {
            let repos = crate::github::RepoStore::load(&path)
                .map(|store| store.repos)
                .unwrap_or_default();
            let shares = self.shares.lock().unwrap().shares.clone();
            let now = Instant::now();
            let due: Vec<(String, crate::github::Repo)> = {
                let mut checks = self.repo_checks.lock().unwrap();
                checks.retain(|name, _| shares.iter().any(|s| &s.name == name));
                shares
                    .iter()
                    .filter_map(|share| {
                        let repo = repos
                            .iter()
                            .find(|r| r.name == share.name && r.path == share.path)?;
                        let fresh = checks.get(&share.name).is_some_and(|(slug, at, _)| {
                            *slug == repo.slug && now.duration_since(*at) < GITHUB_CHECK_EVERY
                        });
                        (!fresh).then(|| (share.name.clone(), repo.clone()))
                    })
                    .collect()
            };
            let mut changed = false;
            for (name, repo) in due {
                let check = policy.check(&repo).await;
                let entry = (repo.slug.clone(), Instant::now(), check.clone());
                let before = self.repo_checks.lock().unwrap().insert(name, entry);
                changed |= before.is_none_or(|(slug, _, old)| slug != repo.slug || old != check);
            }
            if changed {
                self.send_shares();
            }
            tokio::select! {
                _ = tokio::time::sleep(TOOLCHAIN_POLL) => {}
                _ = shutdown.wait_for(|stopped| *stopped) => return,
            }
        }
    }

    /// Tells the owner once a week who used how much of its model accounts (see
    /// [`crate::peer_usage::UsageBook::weekly_summary`]): it looks every hour.
    async fn watch_usage_summary(self: Arc<Self>) {
        let Some(book) = self.peer_usage.clone() else {
            return;
        };
        let mut shutdown = self.shutdown.subscribe();
        loop {
            let (book, today) = (book.clone(), crate::peer_usage::today());
            let summary = tokio::task::spawn_blocking(move || book.weekly_summary(today)).await;
            match summary {
                Ok(Ok(Some(text))) => {
                    let _ = self.events.send(Event::UsageSummary { text });
                }
                Ok(Err(e)) => eprintln!("could not sum up peers' usage of this agent: {e:#}"),
                _ => {}
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(3600)) => {}
                _ = shutdown.wait_for(|stopped| *stopped) => return,
            }
        }
    }

    fn capabilities(&self) -> Vec<Provider> {
        self.executor
            .as_ref()
            .map(|e| e.providers())
            .unwrap_or_default()
    }

    /// Whether its hello says it runs lead turns for peers: it runs models.
    fn runs_lead_turns(&self) -> bool {
        #[cfg(test)]
        if self.hello_without_lead_turns.load(Ordering::Relaxed) {
            return false;
        }
        self.executor.is_some()
    }

    /// The models of the providers this agent serves, as its hello tells peers.
    fn models_offered(&self) -> crate::models::Models {
        let serves = self.capabilities();
        self.models
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| serves.contains(p))
            .map(|(p, c)| (*p, c.clone()))
            .collect()
    }

    /// The models its accounts offer that its tasks may ask for, per provider listed
    /// among `serves` (none: every provider listed).
    fn offers_for(&self, serves: Option<&[Provider]>) -> crate::models::Offers {
        let models = self.models.lock().unwrap().clone();
        self.offers
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| serves.is_none_or(|s| s.contains(p)))
            .map(|(p, list)| {
                let choice = crate::models::choice(&models, *p);
                (*p, crate::models::for_peers(list, &choice))
            })
            .filter(|(_, list)| !list.is_empty())
            .collect()
    }

    /// Tells connected peers (if it serves them) and the application that this agent's
    /// models, or the ones its accounts offer, changed.
    fn models_changed(&self) {
        let serves = self.capabilities();
        if !serves.is_empty() {
            let message = Message::Models {
                models: self.models_offered(),
                offers: self.offers_for(Some(&serves)),
            };
            for handle in self.peers.lock().unwrap().values() {
                let _ = handle.tx.send(message.clone());
            }
        }
        let _ = self.events.send(Event::ModelsChanged);
    }

    fn is_trusted(&self, id: &EndpointId) -> bool {
        self.trust.lock().unwrap().get(id).is_some()
    }

    /// Shows the peer at `addr` the successor statements of this agent's earlier keys,
    /// until it has answered them once since this agent started, so a peer that trusts an
    /// earlier key moves that trust to this one before they connect (see [`crate::keys`]).
    async fn present_successors(&self, addr: &EndpointAddr) {
        if self.key_successors.is_empty()
            || self.successors_presented.lock().unwrap().contains(&addr.id)
        {
            return;
        }
        let request = crate::keys::Request::Successors {
            chain: self.key_successors.clone(),
        };
        // A peer that answers, even to refuse, has seen them; one that can't be reached
        // sees them on a later dial.
        if crate::keys::ask(&self.endpoint, addr.clone(), &request)
            .await
            .is_ok()
        {
            self.successors_presented.lock().unwrap().insert(addr.id);
        }
    }

    /// Closes the connection of the key `old`, which works as its successor until `until`
    /// (Unix seconds), when that grace period ends, unless it is trusted again by then (see
    /// [`TrustStore::get_at`]).
    fn retire_at(self: &Arc<Self>, old: EndpointId, until: u64) {
        let wait = Duration::from_secs(until.saturating_sub(crate::runs::unix_now()));
        let inner = Arc::downgrade(self);
        let mut shutdown = self.shutdown.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = shutdown.wait_for(|stopped| *stopped) => return,
                () = tokio::time::sleep(wait) => {}
            }
            let Some(inner) = inner.upgrade() else {
                return;
            };
            if inner.is_trusted(&old) {
                return;
            }
            if let Some(peer) = inner.peers.lock().unwrap().get(&old) {
                peer.close.notify_one();
            }
        });
    }

    /// Applies what a key request from `from` asks (see [`crate::keys::Request`]) to the
    /// saved allowlist and the live one; says what it did, or why it refused.
    fn apply_key_request(
        self: &Arc<Self>,
        from: EndpointId,
        request: crate::keys::Request,
    ) -> Result<String> {
        let now = crate::runs::unix_now();
        match request {
            crate::keys::Request::Successors { chain } => {
                // Keys this takes off the allowlist close their connections when their grace
                // periods end; keys that already worked as another have their timers.
                let (moved, retired) = self.change_trust(|trust| {
                    let trusted: Vec<EndpointId> = chain
                        .iter()
                        .map(|s| s.old)
                        .filter(|old| trust.peers.iter().any(|p| p.id == *old))
                        .collect();
                    let moved = trust.apply_successors(&chain, now)?;
                    let retired: Vec<(EndpointId, u64)> = trusted
                        .into_iter()
                        .filter_map(|old| Some((old, trust.retiring.get(&old.to_string())?.until)))
                        .collect();
                    Ok((moved, retired))
                })?;
                let Some(last) = chain.last().filter(|_| !moved.is_empty()) else {
                    return Ok("nothing to move: this allowlist trusts the new key".to_owned());
                };
                for (old, until) in retired {
                    self.retire_at(old, until);
                }
                let old_key = match last.grace_until.saturating_sub(now).div_ceil(3600) {
                    0 => "its old key no longer works".to_owned(),
                    1 => "its old key works for 1 more hour".to_owned(),
                    hours => format!("its old key works for {hours} more hours"),
                };
                let _ = self.events.send(Event::PeerKey {
                    warn: false,
                    text: format!(
                        "{} rotated its key: it now connects as {}, with the same grants; \
                         {old_key}",
                        moved.join(", "),
                        last.new.fmt_short(),
                    ),
                });
                Ok(format!("moved {} to the new key", moved.join(", ")))
            }
            crate::keys::Request::Revoke { revocation } => {
                let dropped =
                    self.change_trust(|trust| trust.apply_revocation(&revocation, now))?;
                {
                    let peers = self.peers.lock().unwrap();
                    for id in &dropped.ids {
                        if let Some(peer) = peers.get(id) {
                            peer.close.notify_one();
                        }
                    }
                }
                let names = if dropped.names.is_empty() {
                    let ids: Vec<String> = dropped
                        .ids
                        .iter()
                        .map(|id| id.fmt_short().to_string())
                        .collect();
                    ids.join(", ")
                } else {
                    dropped.names.join(", ")
                };
                let _ = self.events.send(Event::PeerKey {
                    warn: true,
                    text: format!(
                        "{names}: its owner revoked its key with their recovery key; it is \
                         off the allowlist and ignored"
                    ),
                });
                Ok(format!("dropped {names}"))
            }
            crate::keys::Request::Dropped => {
                let name = self
                    .trust
                    .lock()
                    .unwrap()
                    .get(&from)
                    .map(|p| p.name.clone());
                let name = name.ok_or_else(|| anyhow!("not on the allowlist"))?;
                let _ = self.events.send(Event::PeerKey {
                    warn: true,
                    text: format!(
                        "{name} dropped this agent from its allowlist: it no longer takes this \
                         agent's connections"
                    ),
                });
                Ok("noted".to_owned())
            }
        }
    }

    /// Makes `change` to the saved allowlist, if this agent has one, and to the live one.
    /// Gives what the live change gave, or the saved one's when only that succeeded (the
    /// live allowlist lacks entries saved while it runs).
    fn change_trust<T>(&self, change: impl Fn(&mut TrustStore) -> Result<T>) -> Result<T> {
        let saved = self
            .key_profile
            .as_ref()
            .map(|profile| profile.update_trust(&change).map(|(out, _)| out));
        let live = {
            let mut trust = self.trust.lock().unwrap();
            let mut changed = trust.clone();
            let out = change(&mut changed);
            if out.is_ok() {
                *trust = changed;
            }
            out
        };
        match (live, saved) {
            (Ok(out), _) | (Err(_), Some(Ok(out))) => Ok(out),
            (Err(error), _) => Err(error),
        }
    }

    /// Keeps the recovery key an allowlisted peer's hello tells, the first time it tells
    /// one (see [`TrustStore::remember_recovery`]), live and in the saved allowlist.
    fn remember_recovery(&self, id: EndpointId, recovery: EndpointId) {
        if !self.trust.lock().unwrap().remember_recovery(&id, recovery) {
            return;
        }
        if let Some(profile) = self.key_profile.clone() {
            tokio::task::spawn_blocking(move || {
                if let Err(error) = profile.update_trust(|trust| {
                    trust.remember_recovery(&id, recovery);
                    Ok(())
                }) {
                    eprintln!("could not save a peer's recovery key: {error:#}");
                }
            });
        }
    }

    /// Warns this agent's owner when the requester `id` (`name`, with its limit of
    /// `per_hour` tasks an hour) delegates unusually: its tasks an hour, or the `access`
    /// they use, well above its usual (see [`crate::unusual`]).
    fn watch_delegation(&self, id: EndpointId, name: &str, access: Access, per_hour: u32) {
        let Some(watch) = &self.delegation_watch else {
            return;
        };
        let now = crate::runs::unix_now();
        let warning = watch
            .lock()
            .unwrap()
            .admitted(id, name, now, access, per_hour);
        if let Some(warning) = warning {
            let _ = self.events.send(Event::UnusualDelegation {
                name: warning.name,
                id,
                text: warning.text,
            });
        }
    }

    fn admit_connection(self: &Arc<Self>, id: EndpointId) -> bool {
        use std::collections::hash_map::Entry;

        let trust = self.trust.lock().unwrap();
        if trust.ignored.contains(&id) {
            return false;
        }
        if trust.get(&id).is_some() {
            return self.standby_admits(&trust, &id);
        }
        match self.refusals.lock().unwrap().entry(id) {
            Entry::Vacant(entry) => {
                entry.insert(Refusals {
                    next_report: tokio::time::Instant::now() + HOUR,
                    pending: 0,
                });
                let _ = self.events.send(Event::PeerRejected { id, count: None });
            }
            Entry::Occupied(mut entry) => {
                let refused = entry.get_mut();
                refused.pending = refused.pending.saturating_add(1);
                if refused.pending == 1 {
                    let deadline = refused.next_report;
                    let inner = Arc::downgrade(self);
                    let mut shutdown = self.shutdown.subscribe();
                    tokio::spawn(async move {
                        tokio::select! {
                            biased;
                            _ = shutdown.wait_for(|stopped| *stopped) => return,
                            () = tokio::time::sleep_until(deadline) => {}
                        }
                        if let Some(inner) = inner.upgrade() {
                            inner.report_refusals(id);
                        }
                    });
                }
            }
        }
        false
    }

    fn report_refusals(&self, id: EndpointId) {
        let trust = self.trust.lock().unwrap();
        let mut refusals = self.refusals.lock().unwrap();
        let Some(refused) = refusals.get_mut(&id) else {
            return;
        };
        let count = std::mem::take(&mut refused.pending);
        if count > 0 && !trust.ignored.contains(&id) && trust.get(&id).is_none() {
            refused.next_report = tokio::time::Instant::now() + HOUR;
            let _ = self.events.send(Event::PeerRejected {
                id,
                count: Some(count),
            });
        }
    }

    /// Chat requires membership in the live and saved allowlists. A read failure
    /// denies chat; it does not change the live grants used for other peer work.
    fn with_chat_allowlist<T>(
        &self,
        use_list: impl FnOnce(&dyn Fn(&EndpointId) -> bool) -> T,
    ) -> T {
        let live = self.trust.lock().unwrap();
        let saved = self.chat_context_profile.as_ref().map(|p| p.trust());
        use_list(&|id| {
            !self.controls.is_standby()
                && live.get(id).is_some()
                && saved
                    .as_ref()
                    .is_none_or(|saved| saved.as_ref().is_ok_and(|trust| trust.get(id).is_some()))
        })
    }

    fn receive_private_chat(
        &self,
        from: EndpointId,
        mut recipients: Vec<EndpointId>,
        text: String,
    ) {
        if !self.private_chat
            || validate_private_chat(from, &mut recipients, &text).is_err()
            || recipients.binary_search(&self.endpoint.id()).is_err()
        {
            return;
        }
        self.with_chat_allowlist(|allowed| {
            if allowed(&from) {
                let _ = self
                    .events
                    .send(Event::PrivateChat(PrivateChat::new(from, recipients, text)));
            }
        });
    }

    /// Asks the stand-in `question`, from the allowlisted peer `from`'s `/ask-standin` chat
    /// message (see [`crate::standin::peers::InChat`]), when this agent has one. The asker
    /// is the peer by its name on the allowlist, never the name its messages give. The
    /// reply goes to that peer alone, as a chat message; a skip, or a question the stand-in
    /// can't take, sends nothing.
    fn ask_standin(self: &Arc<Self>, from: EndpointId, question: String) {
        let Some(standin) = self.standin.clone() else {
            return;
        };
        // The saved allowlist's name, as the owner's audience lists use it, when there is one.
        let saved = self
            .chat_context_profile
            .as_ref()
            .and_then(|p| p.trust().ok());
        let name = match saved {
            Some(saved) => saved.get(&from).map(|p| p.name.clone()),
            None => self
                .trust
                .lock()
                .unwrap()
                .get(&from)
                .map(|p| p.name.clone()),
        };
        let Some(name) = name else {
            return;
        };
        let inner = self.clone();
        tokio::spawn(async move {
            let asked = match standin.ask(&name, &question).await {
                Ok(asked) => asked,
                Err(error) => {
                    eprintln!("the stand-in couldn't take {name}'s question: {error:#}");
                    return;
                }
            };
            let Some(text) = asked.reply else {
                return;
            };
            let reply = Message::Chat {
                from: inner.name.clone(),
                text,
            };
            if let Some(peer) = inner.peers.lock().unwrap().get(&from) {
                let _ = peer.tx.send(reply);
            }
        });
    }

    fn known_addrs(&self) -> Vec<EndpointAddr> {
        self.peers
            .lock()
            .unwrap()
            .values()
            .map(|p| p.addr.clone())
            .collect()
    }

    fn is_connected(&self, id: &EndpointId) -> bool {
        self.peers.lock().unwrap().contains_key(id)
    }

    fn in_handshake(&self, id: &EndpointId) -> bool {
        self.handshaking.lock().unwrap().contains_key(id)
    }

    /// Whether a peer is reconnecting: it has no connection now, but one in its handshake
    /// (the winner of a simultaneous dial whose loser closed first), or it was reported
    /// connected and not yet reported gone (it dropped moments ago).
    fn reconnecting(&self) -> bool {
        let mut ids: Vec<EndpointId> = self.handshaking.lock().unwrap().keys().copied().collect();
        ids.extend(self.announced.lock().unwrap().iter().copied());
        ids.iter().any(|id| !self.is_connected(id))
    }

    /// Registers a handshaken connection. If both sides dialed each other, both
    /// keep the connection initiated by the lower endpoint id.
    fn register(
        self: &Arc<Self>,
        id: EndpointId,
        mut handle: PeerHandle,
        outbound: bool,
    ) -> Registration {
        let me = self.endpoint.id();
        let trust = self.trust.lock().unwrap();
        if trust.ignored.contains(&id) {
            return Registration::Rejected;
        }
        let mut peers = self.peers.lock().unwrap();
        if !self.standby_admits(&trust, &id) {
            return Registration::Rejected;
        }
        drop(trust);
        let outcome = match peers.get(&id) {
            None => Registration::New,
            Some(old) => {
                let initiator = if outbound { me } else { id };
                if initiator != me.min(id) {
                    return Registration::Rejected;
                }
                // Don't start sending work during the gap before the new Load arrives.
                handle.load = old.load.filter(|load| load.paused);
                old.close.notify_one();
                Registration::Replaced
            }
        };
        self.left.lock().unwrap().remove(&id);
        // A peer gone on purpose that connects again is back (#1309).
        self.departed.lock().unwrap().remove(&id);
        // A peer back within the disconnect grace was never reported gone, so it
        // isn't reported as joining again either.
        if self.announced.lock().unwrap().insert(id) {
            let _ = self.events.send(Event::PeerConnected {
                name: handle.name.clone(),
                id,
            });
        }
        let conn_id = handle.conn_id;
        self.replay_upgrade_reports(id, &handle.tx);
        self.replay_control_report(id, &handle);
        peers.insert(id, handle);
        // A requester can reconnect by replacing a connection whose old reader
        // hasn't noticed it went away yet. It still needs to re-send its steps.
        self.wait_for_step_replays(id, conn_id);
        outcome
    }

    fn unregister(self: &Arc<Self>, id: EndpointId, conn_id: u64) -> Option<oneshot::Receiver<()>> {
        let mut peers = self.peers.lock().unwrap();
        peers.get(&id).filter(|p| p.conn_id == conn_id)?;
        let handle = peers.remove(&id).expect("connection is still registered");
        let (end, ended) = oneshot::channel();
        self.left
            .lock()
            .unwrap()
            .insert(id, Outage { conn_id, _end: end });
        // Online may have tried to dial before our Goodbye closed the previous link.
        let redial = handle.standby_goodbye && !self.controls.is_standby();
        drop(peers);
        // A peer gone on purpose isn't waited for (#1309): what it didn't answer fails now.
        let departed = self
            .departed
            .lock()
            .unwrap()
            .get(&id)
            .map(|(_, departure)| departure.why.clone());
        if let Some(why) = departed {
            self.fail_departed(&id, &why);
        }
        if redial {
            let inner = self.clone();
            tokio::spawn(async move {
                let _ = dial(inner, handle.addr).await;
            });
        }
        Some(ended)
    }

    fn report_disconnected(&self, id: EndpointId, conn_id: u64, name: &str) -> bool {
        let left = self.left.lock().unwrap();
        if left.get(&id).map(|outage| outage.conn_id) != Some(conn_id) {
            return false;
        }
        self.control_disconnected(id);
        if self.announced.lock().unwrap().remove(&id) {
            let _ = self.events.send(Event::PeerDisconnected {
                name: name.to_owned(),
                id,
            });
        }
        self.report_reconnecting(&id, name);
        true
    }

    async fn watch_disconnect(
        self: Arc<Self>,
        id: EndpointId,
        conn_id: u64,
        name: String,
        reconnected: oneshot::Receiver<()>,
    ) {
        let mut shutdown = self.shutdown.subscribe();
        tokio::select! {
            _ = shutdown.wait_for(|stopping| *stopping) => {},
            _ = reconnected => {},
            () = async {
                tokio::join!(
                    self.wait_task_grace(id, conn_id, &name),
                    async {
                        // The plan step's grace starts at the loss, not at the
                        // announcement that waits out a reconnecting handshake.
                        crate::awake::sleep(self.step_task_grace).await;
                        self.expire_disconnect(id, conn_id, true);
                    },
                    async {
                        tokio::time::sleep(self.step_retention).await;
                        self.expire_requester_absence(id, conn_id);
                    },
                );
            } => {
                let mut left = self.left.lock().unwrap();
                if left.get(&id).is_some_and(|outage| outage.conn_id == conn_id) {
                    left.remove(&id);
                }
            }
        }
    }

    async fn wait_task_grace(&self, id: EndpointId, conn_id: u64, name: &str) {
        crate::awake::sleep(DISCONNECT_GRACE).await;
        // A connection back to it still in its handshake (slow under load) ends first.
        let deadline = Instant::now() + SETTLE_WAIT;
        while !self.is_connected(&id) && self.in_handshake(&id) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !self.report_disconnected(id, conn_id, name) {
            return;
        }
        crate::awake::sleep(self.task_grace.saturating_sub(DISCONNECT_GRACE)).await;
        self.expire_disconnect(id, conn_id, false);
    }

    /// Gives up on this outage only, not a peer that came back (even if it left again).
    fn expire_disconnect(&self, id: EndpointId, conn_id: u64, plan_step: bool) {
        let left = self.left.lock().unwrap();
        if left.get(&id).map(|outage| outage.conn_id) != Some(conn_id) {
            return;
        }
        self.fail_pending(&id, plan_step);
        if plan_step {
            return;
        }
        self.cancel_served(&id);
        let gone_requests: Vec<u64> = self
            .approvals
            .lock()
            .unwrap()
            .values()
            .filter(|a| a.requester == id)
            .map(|a| a.task_id)
            .collect();
        for task_id in gone_requests {
            self.withdraw_approval(&id, task_id);
        }
    }

    /// Sends `id` the alerts raised while it wasn't connected, saying how long ago.
    fn send_held(&self, id: EndpointId, tx: &mpsc::UnboundedSender<Message>) {
        let Some(queue) = self.held.lock().unwrap().remove(&id) else {
            return;
        };
        let now = Instant::now();
        for (at, text) in queue {
            let ago = now.duration_since(at);
            if ago >= HOLD_ALERTS_FOR {
                continue;
            }
            let ago = match ago.as_secs() {
                s if s < 60 => "less than a minute".to_owned(),
                s if s < 3600 => format!("{} min", s / 60),
                s => format!("{} h", s / 3600),
            };
            let _ = tx.send(Message::Chat {
                from: self.name.clone(),
                text: format!("{text} (raised {ago} ago, while you weren't connected)"),
            });
        }
    }

    /// Fails the tasks whose grace for `peer` has elapsed.
    fn fail_pending(&self, peer: &EndpointId, plan_step: bool) {
        let mut pending = self.pending.lock().unwrap();
        for (id, task) in
            pending.extract_if(|_, task| &task.peer == peer && task.is_plan_step() == plan_step)
        {
            self.kept.lock().unwrap().remove(&id);
            let _ = task
                .reply
                .send(Err("peer disconnected before returning a result".into()));
        }
    }

    /// Fails at once every task this agent gave `peer`, gone on purpose (#1309), with `why`
    /// rather than after its grace: the ids of those it failed.
    fn fail_departed(&self, peer: &EndpointId, why: &str) -> Vec<u64> {
        let mut pending = self.pending.lock().unwrap();
        let mut failed = Vec::new();
        for (id, task) in pending.extract_if(|_, task| &task.peer == peer) {
            self.kept.lock().unwrap().remove(&id);
            let _ = task.reply.send(Err(why.to_owned()));
            failed.push(id);
        }
        failed
    }

    /// Drops peers `ids`, which its owner removed from the allowlist or ignored: their
    /// connections close. If they were on the allowlist, as `name`, they are gone on purpose
    /// (#1309): the tasks this agent gave them are told to stop and fail at once, so a plan's
    /// steps there move, and their connections close once that is sent.
    fn drop_peers(&self, ids: &[EndpointId], name: Option<&str>) {
        let peers = self.peers.lock().unwrap();
        for id in ids {
            let failed = match name {
                Some(name) => {
                    let departure = Departure {
                        why: format!("{name} was removed from the allowlist"),
                        removed: true,
                    };
                    let why = departure.why.clone();
                    self.departed
                        .lock()
                        .unwrap()
                        .insert(*id, (name.to_owned(), departure));
                    self.fail_departed(id, &why)
                }
                None => Vec::new(),
            };
            let Some(peer) = peers.get(id) else {
                continue;
            };
            for task_id in &failed {
                let _ = peer.tx.send(Message::TaskCancel { task_id: *task_id });
            }
            // Goodbye closes the connection once the cancellations ahead of it are sent.
            if failed.is_empty() || peer.tx.send(Message::Goodbye).is_err() {
                peer.close.notify_one();
            }
        }
    }

    /// A new id for a task (or approval request) this agent gives a peer; ids go on
    /// after a restart where they are kept (see [`AgentConfig::task_ids`]).
    fn new_task_id(&self) -> u64 {
        let id = self.next_task_id.fetch_add(1, Ordering::Relaxed);
        self.keep_task_ids();
        id
    }

    /// Makes sure no new id is `id` or below it (a task from before a restart has it).
    fn reserve_task_id(&self, id: u64) {
        self.next_task_id
            .fetch_max(id.saturating_add(1), Ordering::Relaxed);
        self.keep_task_ids();
    }

    /// Fails `task_id`, which `peer` was given before this agent restarted, unless
    /// `peer` connects within its grace. Once a plan step is sent, later outages get
    /// their own grace.
    fn give_up_unless_back(self: &Arc<Self>, peer: EndpointId, task_id: u64, plan_step: bool) {
        let inner = Arc::downgrade(self);
        let grace = if plan_step {
            self.step_task_grace
        } else {
            self.task_grace
        };
        tokio::spawn(async move {
            if plan_step {
                crate::awake::sleep(grace).await;
            } else {
                tokio::time::sleep(grace).await;
            }
            let Some(inner) = inner.upgrade() else {
                return;
            };
            let peers = inner.peers.lock().unwrap();
            if peers.contains_key(&peer)
                || plan_step
                    && !inner
                        .pending
                        .lock()
                        .unwrap()
                        .get(&task_id)
                        .is_some_and(|p| p.rejoining)
            {
                return;
            }
            inner.complete_pending(
                &peer,
                task_id,
                Err("it didn't come back after this agent restarted".into()),
            );
        });
    }

    fn keep_task_ids(&self) {
        if let Some(path) = &self.task_ids {
            // The latest value, whichever write lands last.
            let _write = self.task_ids_write.lock().unwrap();
            let next = self.next_task_id.load(Ordering::Relaxed);
            if let Err(e) = crate::store::write_atomic(path, next.to_string().as_bytes()) {
                eprintln!(
                    "  could not keep the next task id in {}: {e:#}",
                    path.display()
                );
            }
        }
    }

    fn complete_pending(&self, peer: &EndpointId, task_id: u64, result: Result<Delivered, String>) {
        let mut pending = self.pending.lock().unwrap();
        // Only the peer the task was sent to may answer it.
        if pending.get(&task_id).is_some_and(|p| &p.peer == peer)
            && let Some(task) = pending.remove(&task_id)
        {
            self.kept.lock().unwrap().remove(&task_id);
            let _ = task.reply.send(result);
        }
    }

    /// Reserves a task for one reader, or answers the re-sent request with its latest
    /// progress or result. No reader can replace a running task's cancellation sender.
    fn begin_serving(
        &self,
        conn_id: u64,
        key: TaskKey,
        task: &LlmTask,
        origin: Option<&Origin>,
    ) -> Option<oneshot::Receiver<TaskStop>> {
        let peers = self.peers.lock().unwrap();
        // An old reader cannot renew a step on behalf of the current connection.
        let handle = peers
            .get(&key.0)
            .filter(|handle| handle.conn_id == conn_id)?;
        if self.controls.is_standby() {
            let _ = handle
                .tx
                .send(refused_task(key.1, peer_control::STANDBY.into()));
            return None;
        }
        let mut served = self.served.lock().unwrap();
        if *self.shutdown.borrow() {
            return None;
        }
        if let Some(running) = served.running.get_mut(&key) {
            running.awaiting_replay = None;
            let last = self.last_progress.lock().unwrap().get(&key).cloned();
            if let Some(progress) = last {
                let _ = handle.tx.send(Message::TaskProgress {
                    task_id: key.1,
                    progress,
                });
            }
            return None;
        }
        if let Some(result) = served.recent.get(&key)
            && &result.task == task
            && result.is_recent(self.step_retention)
        {
            let _ = handle.tx.send(result.message.clone());
            return None;
        }
        if self.paused.load(Ordering::Relaxed) {
            let why = format!("{} is {}", self.name, PauseSource::Owner.reason());
            let _ = handle.tx.send(refused_task(key.1, why));
            return None;
        }
        let (cancel, stop) = oneshot::channel();
        served.running.insert(
            key,
            ServedTask {
                cancel: Some(cancel),
                plan_step: is_plan_step(origin),
                label: origin
                    .and_then(Origin::describe)
                    .map(|label| peer_control::clean_label(&label)),
                awaiting_replay: None,
            },
        );
        Some(stop)
    }

    fn finish_serving(&self, key: TaskKey, task: LlmTask, result: Message) {
        let mut served = self.served.lock().unwrap();
        let running = served.running.remove(&key).expect("reserved task");
        served
            .recent
            .retain(|_, result| result.is_recent(self.step_retention));
        served.recent.insert(
            key,
            RecentResult {
                task,
                message: result,
                at: tokio::time::Instant::now(),
                plan_step: running.plan_step,
            },
        );
        served.pulls.remove(&key);
        served.paused_pulls.remove(&key);
        self.served_finished.notify_waiters();
    }

    fn stop_serving(&self) -> bool {
        // Close admission under the same lock as reserving a new served task.
        let mut served = self.served.lock().unwrap();
        self.shutdown.send_replace(true);
        for task in served.running.values_mut() {
            task.stop(TaskStop::Shutdown);
        }
        !served.running.is_empty()
    }

    /// Once admission is closed, wait for the remaining tasks to clean up and audit.
    async fn wait_for_served_tasks(&self) {
        loop {
            let finished = self.served_finished.notified();
            if self.served.lock().unwrap().running.is_empty() {
                return;
            }
            finished.await;
        }
    }

    /// Stops ordinary tasks when their requester's task grace expired.
    fn cancel_served(&self, peer: &EndpointId) {
        let mut served = self.served.lock().unwrap();
        for ((p, _), task) in &mut served.running {
            if p == peer && !task.plan_step {
                task.stop(TaskStop::RequesterGone);
            }
        }
        served
            .recent
            .retain(|(p, _), result| p != peer || result.plan_step);
    }

    fn expire_requester_absence(&self, peer: EndpointId, conn_id: u64) {
        let left = self.left.lock().unwrap();
        if left.get(&peer).map(|outage| outage.conn_id) != Some(conn_id) {
            return;
        }
        for ((p, _), task) in &mut self.served.lock().unwrap().running {
            if *p == peer && task.plan_step {
                task.stop(TaskStop::RequesterAbsent);
            }
        }
    }

    /// Gives a reconnected peer time to ask again, without affecting steps it re-sends.
    /// Called with `peers` locked so replay cannot race marking the tasks.
    fn wait_for_step_replays(self: &Arc<Self>, peer: EndpointId, conn_id: u64) {
        let mut waiting = false;
        for ((p, _), task) in &mut self.served.lock().unwrap().running {
            if *p == peer && task.plan_step && task.cancel.is_some() {
                task.awaiting_replay = Some(conn_id);
                waiting = true;
            }
        }
        if !waiting {
            return;
        }
        let deadline = tokio::time::Instant::now() + self.step_replay_grace;
        let inner = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            let Some(inner) = inner.upgrade() else { return };
            let peers = inner.peers.lock().unwrap();
            if !peers.contains_key(&peer) {
                return; // A new outage is in progress; wait for its own limits.
            }
            for ((p, _), task) in &mut inner.served.lock().unwrap().running {
                if *p == peer && task.awaiting_replay == Some(conn_id) {
                    task.stop(TaskStop::NotReplayed);
                }
            }
        });
    }

    /// Cancels the tasks this agent gave its peers, except those a plan run waits for
    /// again after a restart (see [`Agent::keep_on_exit`]).
    /// Whether there was anything to say.
    fn cancel_delegations_on_shutdown(&self) -> bool {
        let peers = self.peers.lock().unwrap();
        let mut said = false;
        let kept = self.kept.lock().unwrap().clone();
        let pending: Vec<(EndpointId, u64)> = self
            .pending
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| !kept.contains(id))
            .map(|(id, p)| (p.peer, *id))
            .collect();
        for (peer, task_id) in pending {
            if let Some(handle) = peers.get(&peer) {
                said |= handle.tx.send(Message::TaskCancel { task_id }).is_ok();
            }
        }
        said
    }

    /// Reports progress to the requester and keeps the last live update for a reconnect.
    fn send_progress(&self, peer: &EndpointId, task_id: u64, mut progress: Progress) {
        if progress.pull.is_none() {
            progress.pull = self
                .served
                .lock()
                .unwrap()
                .pulls
                .get(&(*peer, task_id))
                .map(|(pull, ..)| pull.clone());
        }
        if progress.retro.is_none() {
            // A round (or a chunk of a check's output) is reported once: a reconnect mustn't
            // count it again.
            let kept = Progress {
                pull_round: None,
                output: None,
                ..progress.clone()
            };
            self.last_progress
                .lock()
                .unwrap()
                .insert((*peer, task_id), kept);
        }
        if let Some(handle) = self.peers.lock().unwrap().get(peer) {
            let _ = handle.tx.send(Message::TaskProgress { task_id, progress });
        }
    }

    /// Tells the tasks waiting for `peer` that it dropped and they wait for it.
    fn report_reconnecting(&self, peer: &EndpointId, name: &str) {
        for task in self.pending.lock().unwrap().values() {
            if &task.peer == peer
                && let Some(progress) = &task.progress
            {
                let grace = if task.is_plan_step() {
                    self.step_task_grace
                } else {
                    self.task_grace
                };
                let text = format!(
                    "lost the connection to {name}; waiting up to {} s for it to come back",
                    grace.as_secs()
                );
                let _ = progress.send(Progress::new(Phase::Reconnecting, text));
            }
        }
    }

    /// Queues approval request `ask` for this agent's user; no id if `requester` has too
    /// many open requests. A preview over the limits, or of files that aren't
    /// previewable, is left out.
    fn add_approval(
        &self,
        requester: EndpointId,
        from: String,
        task_id: u64,
        ask: ApprovalAsk,
        steps: Option<ApprovalSteps>,
    ) -> Option<u64> {
        let ApprovalAsk {
            title,
            text,
            preview,
            changes,
        } = ask;
        let id = self.next_task_id.fetch_add(1, Ordering::Relaxed);
        let size: usize = preview.iter().map(|(k, v)| k.len() + v.len()).sum();
        let preview: crate::preview::Sources =
            if size <= crate::preview::MAX_BYTES && preview.len() <= crate::preview::MAX_FILES {
                preview
                    .into_iter()
                    .filter(|(path, _)| crate::preview::previewable(path))
                    .map(|(path, text)| (path, text.into_bytes()))
                    .collect()
            } else {
                crate::preview::Sources::new()
            };
        {
            let mut approvals = self.approvals.lock().unwrap();
            if self.controls.is_standby() {
                return None;
            }
            // A re-sent request (after a connection was replaced) is already queued.
            if let Some(existing) = approvals
                .values()
                .find(|a| a.requester == requester && a.task_id == task_id)
            {
                return Some(existing.info.id);
            }
            if approvals
                .values()
                .filter(|a| a.requester == requester)
                .count()
                >= MAX_OPEN_APPROVALS
            {
                return None;
            }
            approvals.insert(
                id,
                IncomingApproval {
                    info: ApprovalInfo {
                        id,
                        from: from.clone(),
                        title: title.chars().take(200).collect(),
                        text: text.chars().take(MAX_APPROVAL_TEXT).collect(),
                        preview: crate::preview::label(&preview),
                        plan_signoff: steps.is_some(),
                        changes,
                        delegation_error: None,
                        pull_request: None,
                    },
                    requester,
                    task_id,
                    preview,
                    steps,
                },
            );
        }
        let _ = self.events.send(Event::ApprovalRequested {
            id,
            from,
            title: title.chars().take(200).collect(),
        });
        Some(id)
    }

    /// Drops `requester`'s approval request for its `task_id` (withdrawn).
    fn withdraw_approval(&self, requester: &EndpointId, task_id: u64) {
        let ids: Vec<u64> = {
            let mut approvals = self.approvals.lock().unwrap();
            let ids: Vec<u64> = approvals
                .iter()
                .filter(|(_, a)| &a.requester == requester && a.task_id == task_id)
                .map(|(id, _)| *id)
                .collect();
            for id in &ids {
                approvals.remove(id);
            }
            ids
        };
        for id in ids {
            let _ = self.events.send(Event::ApprovalClosed { id });
        }
    }

    /// Sends `msg` to `peer` over its current connection, waiting out a brief
    /// reconnect (e.g. a duplicate connection being replaced).
    async fn deliver(&self, peer: EndpointId, msg: Message) {
        let deadline = Instant::now() + DISCONNECT_GRACE * 2;
        loop {
            let tx = self.peers.lock().unwrap().get(&peer).map(|h| h.tx.clone());
            if let Some(tx) = tx
                && tx.send(msg.clone()).is_ok()
            {
                return;
            }
            if Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The folderless Work IQ session is only for the worker's authenticated owner.
    fn chat_workiq_gateway(
        &self,
        id: &EndpointId,
    ) -> Option<&Arc<crate::workiq::gateway::Gateway>> {
        if self.owner_id.as_ref() != Some(id) {
            return None;
        }
        self.workiq_gateway
            .as_ref()
            .filter(|gateway| gateway.owner_workiq_enabled())
    }

    /// The owner's squads, for MCP offers that name a `#squad` (none without a squads file).
    fn squads(&self) -> crate::plan::SquadStore {
        let Some(path) = self.squads_path.as_deref() else {
            return crate::plan::SquadStore::default();
        };
        crate::plan::SquadStore::load(path).unwrap_or_else(|err| {
            eprintln!("could not read the squads MCP offers name: {err:#}");
            crate::plan::SquadStore::default()
        })
    }

    /// The GitHub login typed for peer `id`, which is only shown, if it is another person's
    /// peer (see [`Inner::owns_peer`]).
    fn other_person(&self, id: &EndpointId) -> Option<String> {
        if self.owns_peer(id) {
            return None;
        }
        self.trust
            .lock()
            .unwrap()
            .get(id)
            .and_then(|p| p.github.clone())
    }

    /// Who Work IQ results through the gateway are for in a task from `id` (`name` on the
    /// allowlist): its owner's own tasks see what Work IQ allows, a peer its owner granted
    /// `--m365-tools` only its labels. Anyone else is refused, with the grant that would let
    /// it. Another person's peer's calls are audited with their account.
    fn workiq_audience(
        &self,
        id: &EndpointId,
        name: &str,
    ) -> Result<crate::workiq::audit::CallContext> {
        use crate::workiq::audit::{CallContext, Purpose};
        if self.owner.as_deref() == Some(name) {
            return Ok(CallContext::local(Purpose::Gateway));
        }
        let grant = self
            .trust
            .lock()
            .unwrap()
            .get(id)
            .and_then(|p| p.m365.clone());
        match grant {
            Some(grant) if grant.tools => {
                let call = CallContext::peer(name, grant.labels, Purpose::Gateway);
                Ok(call.for_account(self.other_person(id)))
            }
            _ => bail!(
                "{} gives Work IQ (mcp=workiq) only to its owner's own tasks and to peers granted \
                 it, and {name} isn't: its owner can grant it with `proofkin peers allow {name} \
                 --m365 <labels> --m365-tools`",
                self.name
            ),
        }
    }

    /// Who signs off the Microsoft 365 changes of `owner`'s task `task`: `owner`, asked by this
    /// digital worker (see [`OwnerSignOff`]).
    fn owner_sign_off(
        self: &Arc<Self>,
        owner: &EndpointId,
        origin: Option<&Origin>,
        task: &LlmTask,
    ) -> crate::workiq::gateway::ChangeSignOff {
        let agent = Agent {
            inner: self.clone(),
        };
        crate::workiq::gateway::ChangeSignOff {
            approver: Arc::new(OwnerSignOff {
                agent,
                owner: *owner,
            }),
            worker: self.name.clone(),
            task: origin.and_then(|o| o.task),
            prompt: task.prompt.clone(),
        }
    }

    /// Checks the allowlist permission, the shared folder, the hourly quota and the caps on
    /// its owner's accounts for a task from `id`; returns where and with what access it may
    /// run, watches unusual delegation and counts the task in `run` toward `id`'s usage.
    fn admit_task(
        &self,
        id: &EndpointId,
        task: &LlmTask,
        run: &mut TaskRun,
    ) -> Result<(TaskContext, Share)> {
        let (entry_id, name, can_delegate, per_hour, grant, granted_shares, entry) = {
            let trust = self.trust.lock().unwrap();
            let peer = trust
                .get(id)
                .ok_or_else(|| anyhow!("not on the allowlist"))?;
            (
                // An old key that still works as its successor counts as that key.
                peer.id,
                peer.name.clone(),
                peer.can_delegate,
                peer.tasks_per_hour,
                peer.access,
                peer.shares.clone(),
                peer.clone(),
            )
        };
        if !can_delegate {
            bail!(
                "{} does not accept tasks from {name} (not allowed to delegate)",
                self.name
            );
        }
        let share_name = task.share.as_deref().unwrap_or(DATA_SHARE);
        let share = self
            .shares
            .lock()
            .unwrap()
            .get(share_name)
            .filter(|_| granted_shares.iter().any(|s| s == share_name))
            .cloned()
            .ok_or_else(|| {
                anyhow!(
                    "{} has not shared a folder named '{share_name}' with {name}",
                    self.name
                )
            })?;
        let mut access = effective_access(grant, share.max_access);
        let own = self.own();
        // The allowlist the one rule of the owner's own reads, with the marks saved now.
        let trust = self.trust_now(&self.trust.lock().unwrap());
        // Another person's peer: only as far as its GitHub account may read and write the
        // linked repositories the folder holds (checked before work by `check_repo_access`).
        if let Some(repo_access) = &self.repo_access
            && !trust.owns(&own, &entry_id)
        {
            let repos = self.read_linked_repos().map_err(|e| {
                anyhow!("{} couldn't read its linked repositories: {e:#}", self.name)
            })?;
            let checks = repo_access.checks();
            match repo_access.standing(&checks, &trust, &entry_id, &share, &repos) {
                crate::repo_access::Standing::Granted => {}
                crate::repo_access::Standing::ReadOnly if task.pull_request.is_some() => {
                    bail!(
                        "{name}'s GitHub account can only read the repository in folder \
                         '{share_name}', so it gets no pull request steps there"
                    );
                }
                crate::repo_access::Standing::ReadOnly => {
                    access = access.min(Access::ReadOnly);
                }
                crate::repo_access::Standing::Suspended(why) => bail!("{why}"),
                crate::repo_access::Standing::Unchecked => bail!(
                    "{name}'s GitHub access to folder '{share_name}' on {} isn't checked yet",
                    self.name
                ),
            }
        }
        // Unlike the read-only built-ins, deps invokes Cargo and writes to the worktree.
        if task
            .checks
            .iter()
            .chain(&task.left_to_ci)
            .any(|c| c == crate::spec::DEPS)
            && let Some(reason) =
                crate::shares::deps_refusal(access, share.worktrees, || share.has_cargo_lock())
        {
            bail!("folder '{}' on {}: {reason}", share.name, self.name);
        }
        // So does changed, which runs the folder's tests.
        if task
            .checks
            .iter()
            .chain(&task.left_to_ci)
            .any(|c| c == crate::spec::CHANGED)
            && let Some(reason) = crate::shares::changed_refusal(access)
        {
            bail!("folder '{}' on {}: {reason}", share.name, self.name);
        }
        // Checks left to the pull request's CI run here when this worker doesn't leave them.
        let owner_checks: Vec<&String> = task
            .checks
            .iter()
            .chain(&task.left_to_ci)
            .filter(|c| !crate::spec::is_built_in(c))
            .collect();
        for check in &owner_checks {
            if !share.checks.contains_key(*check) {
                bail!(
                    "folder '{}' on {} has no check named '{check}' (it has: {}; built in: {}){}",
                    share.name,
                    self.name,
                    if share.checks.is_empty() {
                        "none".to_owned()
                    } else {
                        share.checks.keys().cloned().collect::<Vec<_>>().join(", ")
                    },
                    crate::spec::BUILT_IN_CHECKS.join(", "),
                    crate::spec::group_hint(&[check.as_str()])
                );
            }
        }
        if !owner_checks.is_empty() && access < Access::Full {
            bail!(
                "checks run the folder's code with {}'s rights, so they need full access; {name} has {access} in '{}'",
                self.name,
                share.name
            );
        }
        if task.patch.is_some() && !(share.worktrees && access >= Access::WorkspaceWrite) {
            bail!(
                "applying a patch needs edit access in a folder shared with --worktrees; '{}' on {} isn't",
                share.name,
                self.name
            );
        }
        // The work context its signed evidence will record must be in its prompt.
        if let Err(e) = crate::evidence::context_uses(&task.prompt, &task.context) {
            bail!("{} refused the task: {e:#}", self.name);
        }
        if let Err(e) = crate::evidence::marked_use(&task.prompt, &task.m365) {
            bail!("{} refused the task: {e:#}", self.name);
        }
        let mut mcp = BTreeMap::new();
        let squads = if task.mcp.is_empty() {
            crate::plan::SquadStore::default()
        } else {
            self.squads()
        };
        for server in &task.mcp {
            let Some(def) = share.mcp.get(server) else {
                bail!(
                    "folder '{}' on {} offers no MCP server named '{server}'",
                    share.name,
                    self.name
                );
            };
            // It runs with the owner's credentials: another person's peer must be named.
            if !crate::shares::mcp_usable_by(def, &entry, &trust, &own, &squads) {
                bail!(
                    "MCP server '{server}' in '{}' on {} runs with its owner's accounts, and its \
                     owner hasn't named {} among the peers that may use it: they can \
                     with `proofkin mcp peers {} {server} {name} --add`",
                    share.name,
                    self.name,
                    trust
                        .other_person_label(&own, &entry_id)
                        .unwrap_or_else(|| name.to_owned()),
                    share.name
                );
            }
            if !def.allows(access) {
                bail!(
                    "MCP server '{server}' in '{}' on {} needs {} access; {name} has {access}",
                    share.name,
                    self.name,
                    def.access
                );
            }
            if def.paused || def.plugin_off {
                bail!(
                    "MCP server '{server}' in '{}' on {} is paused by its owner",
                    share.name,
                    self.name
                );
            }
            if def.workiq {
                // Work IQ through this agent's gateway, with its owner's work data.
                if self.workiq_gateway.is_none() {
                    bail!(
                        "MCP server '{server}' in '{}' is Work IQ, which {} doesn't serve",
                        share.name,
                        self.name
                    );
                }
                self.workiq_audience(id, &name)?;
            }
            mcp.insert(server.clone(), def.clone());
        }
        if !mcp.is_empty() && task.provider == Provider::Codex {
            bail!("Codex tasks can't use MCP servers; ask for copilot or claude");
        }
        // The model it asks for must be one this agent's owner allows, and its effort a
        // reasoning effort it allows (team and PR steps cannot select a model). A context
        // window it doesn't allow isn't refused (the task runs on the largest allowed), but
        // one that isn't a context window is.
        if task.runs_model() {
            let choice = crate::models::choice(&self.models.lock().unwrap(), task.provider);
            if let Err(error) = choice
                .pick(task.model.as_deref())
                .and_then(|_| choice.pick_effort(task.effort.as_deref()))
                .and_then(|_| choice.pick_context(task.context_window.as_deref()))
            {
                let why = format!("{} refused the task: {error:#}", self.name);
                if task.question_only {
                    return Err(QuestionFailure::Selection.with_detail(why));
                }
                bail!("{why}");
            }
        }
        let now = Instant::now();
        let mut log = self.task_log.lock().unwrap();
        let recent = log.entry(entry_id).or_default();
        while recent
            .front()
            .is_some_and(|t| now.duration_since(*t) > HOUR)
        {
            recent.pop_front();
        }
        if recent.len() >= per_hour as usize {
            bail!(
                "{} refused the task: {name} reached its limit of {per_hour} tasks per hour",
                self.name
            );
        }
        // The caps its owner set on what `id` may use of its accounts (#1212).
        let counted = match &self.peer_usage {
            None => None,
            Some(book) => match book.admit(id, &name, crate::peer_usage::today()) {
                Ok(Ok(admitted)) => Some(admitted),
                Ok(Err(reached)) => {
                    if reached.tell {
                        let text = format!(
                            "{name} reached the cap of {} you set on its use of your accounts: \
                             its tasks are refused until {}",
                            reached.cap, reached.until
                        );
                        let _ = self.events.send(Event::UsageCapReached {
                            name: name.clone(),
                            text,
                        });
                    }
                    bail!(
                        "{} refused the task: {name} reached its cap of {} on {}'s accounts; \
                         its tasks are taken again {}",
                        self.name,
                        reached.cap,
                        self.name,
                        reached.until
                    );
                }
                Err(e) => {
                    eprintln!("could not read what peers used of this agent's accounts: {e:#}");
                    bail!(
                        "{} refused the task: it couldn't check {name}'s caps",
                        self.name
                    );
                }
            },
        };
        // A deployed agent's own rules: its release must run, it takes work only after its
        // canary (its owner's canary tasks meanwhile), and within its budgets.
        if let Some(deployed) = &self.deployed {
            let owners_evaluation = self.owner_id == Some(*id)
                && task.share.as_deref() == Some(crate::factory::runner::SHARE);
            deployed
                .admit(task, owners_evaluation)
                .map_err(|(by, message)| {
                    anyhow::Error::new(crate::audit::Refusal { by, message })
                        .context(format!("{} refused the task", self.name))
                })?;
        }
        recent.push_back(now);
        run.counted = counted;
        drop(log);
        self.watch_delegation(entry_id, &name, access, per_hour);
        let mut ctx = TaskContext::new(access, share.path.clone());
        ctx.mcp = mcp;
        Ok((ctx, share))
    }

    /// Runs a peer's task until it finishes or `cancel` fires, then audits it and
    /// reports the outcome. Also says whether it was refused before running.
    async fn serve_task(
        self: &Arc<Self>,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: LlmTask,
        origin: Option<Origin>,
        cancel: oneshot::Receiver<TaskStop>,
    ) -> (Result<Served>, bool, Option<String>) {
        let clock = std::time::SystemTime::now();
        let mut run = TaskRun {
            granted: None,
            leftovers: workspace::Leftovers::new(),
            counted: None,
        };
        let mut stop = None;
        let mut machine_stop = None;
        let mut stopping = false;
        // Dropping the work stops the provider run, team run, or pull request wait,
        // and stops checks and leftover processes before removing its worktree.
        let result = tokio::select! {
            biased;
            cause = cancel => {
                let reason = match cause {
                    Ok(TaskStop::Requested) => format!("cancelled by {from}"),
                    Ok(TaskStop::RequesterGone) => {
                        format!("stopped: {from} was gone for {} s", self.task_grace.as_secs())
                    }
                    Ok(TaskStop::RequesterAbsent) => {
                        let seconds = self.step_retention.as_secs();
                        let hour = HOUR.as_secs();
                        let gone = if seconds >= hour && seconds.is_multiple_of(hour) {
                            format!("{} h", seconds / hour)
                        } else {
                            format!("{seconds} s")
                        };
                        format!("stopped: {from} was gone for {gone}")
                    }
                    Ok(TaskStop::NotReplayed) => {
                        format!("stopped: {from} no longer waits for it")
                    }
                    Ok(TaskStop::Standby) => {
                        let reason = format!("{} went offline before it finished the task", self.name);
                        machine_stop = Some(reason.clone());
                        reason
                    }
                    Ok(TaskStop::Upgrade) => {
                        let reason = format!("{} stopped the task to install an upgrade now", self.name);
                        machine_stop = Some(reason.clone());
                        reason
                    }
                    Ok(TaskStop::Shutdown) => {
                        stopping = true;
                        let reason = format!("{} stopped before it finished the task", self.name);
                        machine_stop = Some(reason.clone());
                        reason
                    }
                    Err(_) => "stopped: the worker lost its handle on the task".to_owned(),
                };
                let reason = crate::redact::redact(&reason).0;
                let detail = if machine_stop.is_some() { reason.clone() } else { format!("task {reason}") };
                stop = Some(reason);
                Err(if task.question_only {
                    QuestionFailure::Cancelled.with_detail(detail)
                } else {
                    anyhow!("{detail}")
                })
            }
            result = self.run_peer_task(id, from, task_id, &task, origin.as_ref(), &mut run) => {
                result
            }
        };
        self.last_progress.lock().unwrap().remove(&(*id, task_id));
        let refused = stopping || (run.granted.is_none() && stop.is_none());
        let unsuccessful = match &result {
            Ok(served) if !served.ok => Some(if let Some(why) = &served.stopped {
                anyhow!("{why}")
            } else if served.evidence.team.is_some() {
                anyhow!("the team run did not pass")
            } else if task.pull_request.is_some() {
                anyhow!("its pull request was closed without being merged")
            } else {
                anyhow!(
                    "checks failed: {}",
                    served
                        .evidence
                        .checks
                        .iter()
                        .filter(|check| !check.passed)
                        .map(|check| check.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }),
            _ => None,
        };
        let audited = result
            .as_ref()
            .map(|_| ())
            .and(unsuccessful.as_ref().map_or(Ok(()), Err));
        let mut entry =
            AuditEntry::from_result(from, id, task_id, &task, run.granted, audited, clock);
        if stop.is_some() {
            entry.outcome = Outcome::Cancelled;
        }
        entry.workspace_processes = run.leftovers.into_report();
        entry.origin = origin
            .as_ref()
            .and_then(Origin::describe)
            .or_else(|| task.lead.as_ref().map(lead::describe));
        entry.model = result.as_ref().ok().and_then(|s| s.model.clone());
        entry.usage = result.as_ref().ok().and_then(|s| s.usage.clone());
        // A task that ran counts toward its requester's usage; one refused after all doesn't.
        if let Some(counted) = run.counted.take()
            && run.granted.is_some()
            && let Err(e) = counted.finish(entry.usage.as_ref(), entry.duration_ms)
        {
            eprintln!("could not record what {from}'s task used of this agent's accounts: {e:#}");
        }
        // A deployed agent's tasks are its release's, whatever they asked to act as.
        if let Some(pinned) = self.deployed.as_ref().and_then(|d| d.current().ok()) {
            entry.agent = Some(pinned.label());
        }
        if let Ok(served) = &result {
            entry.fallback = served.fallback.clone();
            entry.attempts = Some(served.evidence.attempts).filter(|n| *n > 0);
            let checks = &served.evidence.checks;
            if !checks.is_empty() {
                entry.checks = Some(crate::audit::CheckTally {
                    passed: checks.iter().filter(|c| c.passed).count() as u32,
                    total: checks.len() as u32,
                });
            }
        }
        if let Err(e) = &result {
            entry.refused_by = crate::audit::refused_by(e).map(str::to_owned);
        }
        // Another person's peer acting with the owner's MCP servers: audited with its account
        // when the allowlist names one.
        entry.account = self.other_person(id);
        if entry.access.is_some() {
            entry.mcp = task.mcp.clone();
        }
        if let Some(audit) = &self.audit {
            audit.record(&entry);
        }
        let event = match (&audited, entry.outcome) {
            (Err(e), Outcome::Refused) => Event::TaskRefused {
                from: from.to_owned(),
                task_id,
                reason: format!("{e:#}"),
            },
            (_, outcome) => Event::TaskCompleted {
                from: from.to_owned(),
                task_id,
                outcome,
                stop,
            },
        };
        let _ = self.events.send(event);
        (result, refused, machine_stop)
    }

    fn peer_task_in_progress(&self) -> crate::keep_awake::WorkGuard {
        crate::keep_awake::WorkGuard::start(
            self.keep_awake.as_ref(),
            crate::keep_awake::Kind::PeerTask,
        )
    }

    /// Checks and runs a peer's task; sets `granted` once it is admitted.
    async fn run_peer_task(
        self: &Arc<Self>,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: &LlmTask,
        origin: Option<&Origin>,
        run: &mut TaskRun,
    ) -> Result<Served> {
        if task.question_only
            && (task.team.is_some()
                || !task.mcp.is_empty()
                || !task.checks.is_empty()
                || !task.left_to_ci.is_empty()
                || task.attempts.is_some()
                || task.patch.is_some()
                || task.pull_request.is_some()
                || !task.context.is_empty()
                || !task.m365.is_empty()
                || task.share.is_some())
        {
            bail!("Chat questions cannot use workspaces, tools, checks, or attached context.");
        }
        if task.lead.is_some() {
            lead::check(task)?;
        }
        self.check_repo_access(id, task).await?;
        if task.check_run.is_some() {
            if !self.serve_checks {
                bail!("{} does not serve checks on demand", self.name);
            }
            return self
                .run_checks_on_demand(id, from, task_id, task, origin, run)
                .await;
        }
        if let Some(request) = &task.team {
            // A deployed agent whose release doesn't delegate hands work to nobody.
            if let Some(pinned) = self.deployed.as_ref().and_then(|d| d.current().ok())
                && !pinned.delegate
            {
                return Err(anyhow::Error::new(crate::audit::Refusal {
                    by: "delegate",
                    message: format!(
                        "{} doesn't hand work to other agents: its release doesn't delegate",
                        pinned.label()
                    ),
                })
                .context(format!("{} refused the team step", self.name)));
            }
            return self
                .lead_team(id, from, task_id, task, request, origin, run)
                .await;
        }
        if let Some(ask) = &task.pull_request {
            return self
                .open_pull_request(id, from, task_id, task, ask, origin, run)
                .await;
        }
        let executor = self
            .executor
            .as_ref()
            .ok_or_else(|| anyhow!("{} does not serve tasks", self.name))?;
        if !executor.providers().contains(&task.provider) {
            bail!("{} does not serve {}", self.name, task.provider);
        }
        let (mut ctx, share) = self.admit_task(id, task, run)?;
        // A lead turn reads, whatever its requester may do in the folder.
        if task.lead.is_some() {
            ctx.access = Access::ReadOnly;
        }
        let question_folder = task
            .question_only
            .then(crate::factory::draft::EmptyFolder::new)
            .transpose()?;
        if let Some(folder) = &question_folder {
            ctx = TaskContext::new(Access::ReadOnly, folder.path());
        }
        // Past a full queue it is refused, before it counts as admitted.
        let editing = ctx.access >= Access::WorkspaceWrite;
        let (place, ready) =
            self.queue_task(id, task_id, editing.then_some(share.name.as_str()), true)?;
        run.granted = Some(ctx.access);
        let _awake = self.peer_task_in_progress();
        let _ = self.events.send(Event::TaskReceived {
            from: from.to_owned(),
            task_id,
            provider: task.provider,
            origin: origin.cloned(),
            team: false,
        });
        let work = async {
            let _slot = place;
            ready
                .await
                .expect("a queued task stays until scheduled or cancelled");
            self.attempt_task(
                executor.as_ref(),
                id,
                from,
                task_id,
                task,
                origin,
                ctx,
                &share,
                &run.leftovers,
            )
            .await
        };
        // A deployed agent's budget: no task runs longer than it allows.
        let limit = self
            .deployed
            .as_ref()
            .and_then(|d| d.current().ok())
            .and_then(|p| p.budgets.timeout_secs.map(|s| (p.label(), s)));
        match limit {
            Some((label, secs)) => tokio::time::timeout(Duration::from_secs(secs), work)
                .await
                .unwrap_or_else(|_| {
                    let detail = format!(
                        "stopped after {} minutes: {label}'s budget allows no longer a task",
                        secs.div_ceil(60)
                    );
                    Err(if task.question_only {
                        QuestionFailure::TimedOut.with_detail(detail)
                    } else {
                        anyhow!("{detail}")
                    })
                }),
            None => work.await,
        }
    }

    /// Asks this agent's own user to approve `ask` and waits for the signed answer (`ok` =
    /// approved). Dropping the wait withdraws the request.
    async fn ask_own_user(self: &Arc<Self>, ask: ApprovalAsk) -> Result<Delivered> {
        let task_id = self.new_task_id();
        let me = self.endpoint.id();
        let (reply, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(
            task_id,
            PendingTask {
                peer: me,
                _work: None,
                reply,
                request: None,
                progress: None,
                rejoining: false,
            },
        );
        self.add_approval(me, self.name.clone(), task_id, ask, None);
        let mut guard = CancelOnDrop {
            inner: self.clone(),
            peer: me,
            task_id,
            armed: true,
        };
        let result = rx.await;
        guard.armed = false;
        reply_result(result)
    }

    /// Runs pull request step `task` from `from` (see [`crate::pulls`]): opens the pull
    /// request from the branch an earlier task of `from`'s committed to in this folder (or
    /// finds the one opened for it before), asks the step's reviewers to review one it
    /// opened, and follows it until it is merged (done) or closed (failed), saying where it
    /// is. Model and branch maintenance take a slot, not the wait for it to merge.
    #[allow(clippy::too_many_arguments)]
    async fn open_pull_request(
        self: &Arc<Self>,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: &LlmTask,
        ask: &PullRequestAsk,
        origin: Option<&Origin>,
        run: &mut TaskRun,
    ) -> Result<Served> {
        let pulls = self
            .pulls
            .clone()
            .ok_or_else(|| anyhow!("{} doesn't open pull requests", self.name))?;
        let (ctx, share) = self.admit_task(id, task, run)?;
        if !share.pull_requests {
            bail!(
                "folder '{}' on {} doesn't take pull request steps; its owner allows them with: proofkin share pull-requests {}",
                share.name,
                self.name,
                share.name
            );
        }
        if !share.worktrees || ctx.access < Access::WorkspaceWrite {
            bail!(
                "a pull request step needs edit access in a folder shared with --worktrees; {from} has {} in '{}' on {}",
                ctx.access,
                share.name,
                self.name
            );
        }
        let CheckedWork { signed, resume } = if let Some(takeover) = &ask.takeover {
            let signed = &takeover.signed;
            signed
                .verify_record()
                .context("the original work doesn't verify")?;
            if signed.kind != EvidenceKind::Task
                || signed.requester_id != id.to_string()
                || !crate::pulls::task_branch_ok(&ask.branch)
                || !signed.git.as_ref().is_some_and(|git| {
                    git.branch == ask.branch && git.commit.as_ref() == Some(&ask.commit)
                })
            {
                bail!("the pull request isn't for this requester's signed work");
            }
            CheckedWork {
                signed: signed.clone(),
                resume: None,
            }
        } else {
            crate::pulls::check_own_work(
                &share.path,
                ask,
                &id.to_string(),
                &self.endpoint.id().to_string(),
            )
            .await?
        };
        run.granted = Some(ctx.access);
        let _awake = self.peer_task_in_progress();
        let _ = self.events.send(Event::TaskReceived {
            from: from.to_owned(),
            task_id,
            provider: task.provider,
            origin: origin.cloned(),
            team: false,
        });
        let work = async {
            let waiting = self.wait_outside(id, task_id, WaitKind::Github);
            // Only the sign-offs that check out go on the pull request.
            let mut checked = ask.clone();
            checked.signoffs.retain(|s| s.checks_out(&id.to_string()));
            let left_out = ask.signoffs.len() - checked.signoffs.len();
            // Who asked, by the GitHub account they proved (#1204), and who did the work (#1208).
            let github = {
                let live = self.trust.lock().unwrap();
                match &self.repo_access {
                    Some(access) => access.trust_now(&live).proven_github(id),
                    None => live.proven_github(id),
                }
            };
            let model = authorship::commit_model(&share.path, &ask.commit).await;
            let mut asked = crate::pulls::Asked {
                by: from.to_owned(),
                run: origin.and_then(|o| o.run.clone()),
                plan: origin.and_then(|o| o.plan),
                step: origin.and_then(|o| o.step.clone()),
                approval: None,
                github,
                done_by: Some(crate::pulls::DoneBy::of(&signed, model)),
            };
            // Its owner approves each one first, unless an earlier try opened it already.
            if share.pull_request_approval
                && ask.takeover.is_none()
                && resume.is_none()
                && pulls.find(&share.name, &checked).await?.is_none()
            {
                waiting.set(WaitKind::Owner);
                self.send_progress(
                    id,
                    task_id,
                    Progress {
                        waiting: Some(Waiting::Signoff),
                        ..Progress::new(
                            Phase::PullRequest,
                            format!(
                                "waiting for {} to approve opening the pull request from {}",
                                self.name, ask.branch
                            ),
                        )
                    },
                );
                let mut text = format!(
                    "{from} asks you to open a pull request in '{}' with your GitHub account, with work this agent did for them:\n\n- Title: {}\n- Branch: `{}` (commit `{}`): the GitHub card's task branches can show its changes\n",
                    share.name,
                    checked.title,
                    checked.branch,
                    checked.commit.chars().take(12).collect::<String>()
                );
                if !checked.signoffs.is_empty() {
                    text += &format!(
                        "- Sign-offs it lists: {}\n",
                        checked
                            .signoffs
                            .iter()
                            .map(|s| format!("{} ({})", s.evidence.signer, s.step))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                if !checked.reviewers.is_empty() {
                    text += &format!("- Asked to review: {}\n", checked.reviewers.join(", "));
                }
                if !task.issues.is_empty() {
                    text += &format!("- It closes: {}\n", task.issues.join(", "));
                }
                if checked.draft {
                    text += "- Opens as a draft\n";
                }
                text += "\nApproving pushes the branch and opens the pull request, which says you approved it.";
                let answer = self
                    .ask_own_user(ApprovalAsk {
                        title: format!("Open a pull request in {} for {from}?", share.name),
                        text,
                        ..ApprovalAsk::default()
                    })
                    .await?;
                let note = answer
                    .output
                    .split_once(": ")
                    .map(|(_, note)| note.trim().to_owned())
                    .unwrap_or_default();
                if !answer.ok {
                    bail!(
                        "{} didn't approve opening the pull request{}",
                        self.name,
                        if note.is_empty() {
                            String::new()
                        } else {
                            format!(": {note}")
                        }
                    );
                }
                asked.approval = Some(crate::pulls::OwnerApproval {
                    by: self.name.clone(),
                    note,
                });
                waiting.set(WaitKind::Github);
            }
            if ask.takeover.is_none() {
                self.send_progress(
                    id,
                    task_id,
                    Progress::new(
                        Phase::PullRequest,
                        format!("opening the pull request from {}", ask.branch),
                    ),
                );
            }
            let mut head = resume
                .as_ref()
                .map_or_else(|| ask.commit.clone(), |(head, _)| head.clone());
            let opened = if let Some(takeover) = &ask.takeover {
                let (opened, fetched) = self
                    .adopt_pull_request(pulls.as_ref(), id, task_id, &share, ask, takeover)
                    .await?;
                head = fetched;
                opened
            } else if let Some((head, number)) = &resume {
                let mut at_tip = checked.clone();
                at_tip.commit.clone_from(head);
                pulls
                    .find(&share.name, &at_tip)
                    .await?
                    .filter(|pr| pr.number == *number)
                    .with_context(|| {
                        format!("couldn't find the pull request #{number} this step updated")
                    })?
            } else {
                pulls
                    .open(&share.name, &checked, &task.issues, &asked)
                    .await?
            };
            if opened.state == "OPEN" {
                self.send_progress(
                    id,
                    task_id,
                    Progress {
                        pull: Some((&opened).into()),
                        ..pull_request_progress(&opened, "is open")
                    },
                );
            }
            // Reviewers are asked once, when it is opened: asking again would ask those who
            // reviewed it already to review it again.
            let mut reviews = Vec::new();
            if !opened.existed {
                let (logins, not) = crate::pulls::reviewers_to_ask(&checked);
                if !logins.is_empty() {
                    self.send_progress(
                        id,
                        task_id,
                        Progress::new(
                            Phase::PullRequest,
                            format!(
                                "asking {} to review pull request #{}",
                                logins.join(", "),
                                opened.number
                            ),
                        ),
                    );
                    reviews = pulls
                        .request_reviews(&share.name, opened.number, &logins)
                        .await;
                }
                reviews.extend(not);
            }
            let reviewing: Vec<&str> = reviews
                .iter()
                .filter(|r| r.not_asked.is_none())
                .map(|r| r.login.as_str())
                .collect();
            let (state, without_ci) = self
                .follow_pull_request(
                    pulls.as_ref(),
                    id,
                    task_id,
                    &share,
                    &opened,
                    ask,
                    &signed,
                    head,
                    &reviewing,
                    ask.retry_profile.as_deref().unwrap_or(from),
                    &run.leftovers,
                )
                .await;
            drop(waiting);
            let merged = state == "MERGED";
            let plural =
                |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
            let mut with = Vec::new();
            if opened.proof {
                with.push("its signed proof".to_owned());
            }
            if !opened.existed && !checked.signoffs.is_empty() {
                with.push(plural(checked.signoffs.len(), "sign-off"));
            }
            let mut notes = Vec::new();
            if left_out > 0 {
                notes.push(format!(
                    "{} left out: {}",
                    plural(left_out, "sign-off"),
                    if left_out == 1 {
                        "its record doesn't check out"
                    } else {
                        "their records don't check out"
                    }
                ));
            }
            if let Some(takeover) = &ask.takeover {
                notes.push(takeover.note(&self.name));
            } else if opened.existed {
                notes.push(
                    if asked.step.is_some() {
                        "an earlier try of this step opened it"
                    } else {
                        "it was opened before, from the same work"
                    }
                    .to_owned(),
                );
            }
            if let Some(approval) = &asked.approval {
                notes.push(format!("{} approved opening it", approval.by));
            }
            let mut output = format!(
                "Pull request #{} {}: {}\n\nIt has the work of branch `{}` (commit `{}`){}{}.{}",
                opened.number,
                if merged {
                    "was merged"
                } else {
                    "was closed without being merged"
                },
                opened.url,
                ask.branch,
                ask.commit.chars().take(12).collect::<String>(),
                if with.is_empty() {
                    String::new()
                } else {
                    format!(", with {}", with.join(" and "))
                },
                notes.iter().map(|n| format!("; {n}")).collect::<String>(),
                crate::pulls::reviews_text(&reviews)
            );
            if let Some(record) = without_ci.as_ref().filter(|_| merged) {
                output += &format!(
                    "\n\nThis repository has no CI: it merged on {}.",
                    crate::pulls::checks_without_ci(record, &self.name)
                );
            }
            let mut evidence = Evidence::new(
                EvidenceKind::Task,
                &self.name,
                self.endpoint.id(),
                *id,
                task_id,
            );
            evidence.share = Some(share.name.clone());
            evidence.prompt_sha256 = sha256_hex(task.prompt.as_bytes());
            // The work's checks that fail without the change too left the decision to CI.
            let deferred: Vec<String> = signed
                .checks
                .iter()
                .filter(|check| check.fails_anyway())
                .map(|check| check.name.clone())
                .collect();
            // The work's checks the boss left to the pull request's CI: that CI is their gate.
            let left = &signed.left_to_ci;
            let record = task.record_pull_request_checks || !left.is_empty();
            if merged && (record || !deferred.is_empty()) {
                match pulls
                    .merged_evidence(&share.name, opened.number, &ask.branch)
                    .await
                {
                    Ok(pull) => {
                        if let Some(pull) = pull.as_ref().filter(|_| !deferred.is_empty()) {
                            let decided = crate::pulls::ci_decided(&deferred, pull);
                            output += &format!("\n\n{decided}");
                        }
                        if let Some(pull) = pull.as_ref().filter(|_| !left.is_empty()) {
                            output += &format!("\n\n{}", crate::pulls::ci_left(left, pull));
                        }
                        evidence.pull_request = pull
                            .filter(|pull| record && pull.has_passing_checks())
                            .map(|mut pull| {
                                // Older requesters can't verify a job's time they don't know.
                                if !task.record_ci_times {
                                    for check in &mut pull.checks {
                                        check.millis = None;
                                    }
                                }
                                pull
                            });
                    }
                    Err(error) => {
                        let detail = crate::redact::redact(&format!("{error:#}")).0;
                        output += &format!(
                            " Couldn't verify the merged head's checks: {}",
                            crate::runs::one_line(&detail)
                        );
                    }
                }
            }
            let evidence = evidence.sign(&output, self.endpoint.secret_key());
            Ok(Served {
                ok: merged,
                output,
                evidence,
                patch: None,
                stopped: None,
                model: None,
                fallback: None,
                usage: None,
            })
        };
        let agent = Arc::clone(self);
        let peer = *id;
        let report = move |text| {
            agent.send_progress(&peer, task_id, Progress::new(Phase::PullRequest, text));
        };
        crate::github::PUSH_PROGRESS
            .scope(Box::new(report), work)
            .await
    }

    /// Follows the pull request until it merges or closes: its state then, and the signed
    /// record of the checks this agent ran on its head merged with its base when its
    /// repository has no CI and the folder lets the boss merge on them (#1153).
    #[allow(clippy::too_many_arguments)]
    async fn follow_pull_request(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        ask: &PullRequestAsk,
        signed: &Evidence,
        mut head: String,
        reviewing: &[&str],
        boss: &str,
        leftovers: &workspace::Leftovers,
    ) -> (String, Option<Evidence>) {
        if matches!(opened.state.as_str(), "MERGED" | "CLOSED") {
            return (opened.state.clone(), None);
        }
        let retry_signal = Arc::new(Notify::new());
        // Set by the boss's merge queue: merge the base in, though GitHub reports no conflict.
        let update_asked = Arc::new(AtomicBool::new(false));
        self.served.lock().unwrap().pulls.insert(
            (*id, task_id),
            (
                opened.into(),
                Arc::clone(&retry_signal),
                Arc::clone(&update_asked),
            ),
        );
        self.send_progress(
            id,
            task_id,
            Progress {
                waiting: Some(Waiting::Github),
                ..Progress::new(
                    Phase::PullRequest,
                    format!(
                        "pull request #{} is open{}: waiting for it to be merged ({})",
                        opened.number,
                        if reviewing.is_empty() {
                            String::new()
                        } else {
                            format!(", with a review asked of {}", reviewing.join(", "))
                        },
                        opened.url
                    ),
                )
            },
        );
        // The boss that merges it on its own once it's green, if it does.
        let merger = ask.boss_merges.then_some(boss);
        // Its boss's switch asks Copilot here only when the boss is this owner's own peer:
        // another person's would have this owner's account pay for the review (#1282).
        let boss_copilot = ask.copilot_review && self.owns_peer(id);
        let report = |previous: &mut String, note: &str, waiting: Waiting| {
            if previous != note {
                self.pull_wait(id, task_id, opened, note, waiting);
                *previous = note.to_owned();
            }
        };
        let mut copilot = self
            .pull_copilot(
                pulls,
                id,
                task_id,
                share,
                opened,
                (!opened.existed).then_some(&head),
                boss_copilot,
            )
            .await;
        let mut copilot_head = head.clone();
        let mut copilot_done = None;
        let mut unasked_push = false;
        let mut tried: HashMap<(String, String), RetryRound> = HashMap::new();
        // Heads whose CI this step cancelled, or tried to, because they conflicted.
        let mut cancelled_heads: HashSet<String> = HashSet::new();
        let mut round_watch = None;
        let mut review_note = String::new();
        let mut ci_note = String::new();
        let mut last_wait = String::new();
        let mut ready_head = String::new();
        // What it still needs approved (#1126), and what its card was last sent of it.
        let mut approvals_watch =
            crate::pulls::approvals::Watch::new(&head, reviewing, crate::check_history::now_ms());
        approvals_watch.ask_people(ask.people);
        let mut approvals: Option<crate::pulls::approvals::Approvals> = None;
        let mut approvals_sent: Option<crate::pulls::approvals::Approvals> = None;
        // The review threads its card last listed for a person (#1213).
        let mut held_sent: Vec<crate::protocol::HeldReview> = Vec::new();
        let (plan_reviewers, _) = crate::pulls::reviewers_to_ask(ask);
        let mut retrying_reviews = false;
        // The last head a maintenance round here pushed, and what that round was: the wait
        // for its checks names it.
        let mut pushed_round: Option<(String, String)> = None;
        // The head GitHub reports and when this step first saw it: GitHub calls a head clean
        // before its CI starts when nothing requires checks, so it waits for them a while.
        let mut head_seen: Option<(String, tokio::time::Instant)> = None;
        let progress = |note: &str| self.pull_progress(id, task_id, opened, note);
        let mut statuses = PullStatuses {
            pulls,
            share: &share.name,
            report: &progress,
            leftovers,
            warned: false,
        };
        let report_retry = |wait: &RetryWait, last_wait: &mut String, poll_after: &mut Duration| {
            report(last_wait, &wait.message(), Waiting::Retry);
            *poll_after = (*poll_after).min(wait.remaining());
        };
        let mut poll_after = pulls.poll();
        let mut retry_requested = false;
        // In a repository without CI (#1153): whether it has a CI workflow, as GitHub last
        // said for a head, and what the folder's checks found on a head merged with its base
        // (their signed record, or why they didn't pass), when its owner lets the boss merge
        // on them.
        let mut has_ci: Option<(String, bool)> = None;
        let mut no_ci: Option<(String, std::result::Result<Evidence, String>)> = None;
        // Its requester pauses it (#1035): no round and no merge until it resumes. A round in
        // progress stops, and its card says which (#1309).
        let mut paused = self
            .served
            .lock()
            .unwrap()
            .paused_pulls
            .entry((*id, task_id))
            .or_insert_with(|| watch::Sender::new(false))
            .subscribe();
        let mut dropped: Option<String> = None;
        loop {
            retry_requested |= tokio::select! {
                () = tokio::time::sleep(poll_after) => false,
                () = retry_signal.notified() => true,
                Ok(()) = paused.changed() => false,
            };
            poll_after = pulls.poll();
            if let Some(text) = pulls.rate_notice() {
                let _ = self.events.send(Event::GithubRateLow { text });
            }
            let now = match pulls.status(&share.name, opened.number).await {
                Ok(now) => now,
                Err(error) => {
                    let note = crate::redact::redact(&format!(
                        "waiting for GitHub to report the pull request's state: {error:#}"
                    ))
                    .0;
                    report(&mut last_wait, &note, Waiting::Github);
                    continue;
                }
            };
            if matches!(now.state.as_str(), "MERGED" | "CLOSED") {
                let checked = no_ci
                    .and_then(|(at, checked)| checked.ok().filter(|_| at == head))
                    .filter(|_| now.state == "MERGED");
                return (now.state, checked);
            }
            if *paused.borrow_and_update() {
                report(
                    &mut last_wait,
                    &paused_note(dropped.as_deref()),
                    Waiting::Person,
                );
                continue;
            }
            dropped = None;
            let Some(tip) = now.head.as_ref().filter(|tip| tip.branch == ask.branch) else {
                report(
                    &mut last_wait,
                    "waiting for GitHub to report this pull request's head",
                    Waiting::Github,
                );
                continue;
            };
            if head_seen
                .as_ref()
                .is_none_or(|(seen, _)| *seen != tip.commit)
            {
                head_seen = Some((tip.commit.clone(), tokio::time::Instant::now()));
            }
            let watch =
                round_watch.get_or_insert_with(|| MaintenanceRounds::watch(&share.path, &tip.id));
            let Ok(mut rounds) = watch.try_lock() else {
                continue;
            };

            // Only maintain the signed work or a verified descendant. GitHub and
            // origin can disagree briefly while a push is being reported.
            if tip.commit != head {
                match self
                    .inspect_pull_head(pulls, id, share, tip, &ask.commit)
                    .await
                {
                    Ok(Some(author)) => {
                        head.clone_from(&tip.commit);
                        unasked_push = false;
                        retrying_reviews = false;
                        let short: String = head.chars().take(7).collect();
                        let note = format!("adopted head {short} pushed by {author}");
                        self.pull_wait(
                            id,
                            task_id,
                            opened,
                            &crate::redact::redact(&note).0,
                            Waiting::Github,
                        );
                        last_wait.clear();
                    }
                    Ok(None) => {
                        report(
                            &mut last_wait,
                            "the branch no longer contains the signed work; waiting for a person",
                            Waiting::Person,
                        );
                        continue;
                    }
                    Err(error) => {
                        let note = crate::redact::redact(&format!(
                            "waiting to verify the pull request's head: {error:#}"
                        ))
                        .0;
                        report(&mut last_wait, &note, Waiting::Github);
                        continue;
                    }
                }
            }

            // Read the submitted review first, then its threads. A review without any
            // comments also counts as finished; a review of the old head doesn't.
            let mut copilot_wait = None;
            if copilot_head != tip.commit || copilot.is_none() {
                // Another attempt watching this PR may have pushed and asked on this head.
                match pulls
                    .copilot_review(&share.name, opened.number, None, false)
                    .await
                {
                    Ok((review, _)) => {
                        copilot = Some(review);
                        copilot_head.clone_from(&tip.commit);
                    }
                    Err(error) => {
                        copilot_wait = Some(
                            crate::redact::redact(&format!(
                                "the status of the Copilot review request ({error:#})"
                            ))
                            .0,
                        );
                        copilot = None;
                    }
                }
            }
            if let Some(review) = &copilot
                && review.pending_at(&tip.commit)
                && copilot_done.as_ref() != Some(&tip.commit)
            {
                match pulls.copilot_reviewed(&share.name, &tip.id, review).await {
                    Ok(true) => {
                        copilot_done = Some(tip.commit.clone());
                    }
                    Ok(false) => copilot_wait = Some("Copilot's review".to_owned()),
                    Err(error) => {
                        copilot_wait = Some(
                            crate::redact::redact(&format!(
                                "GitHub to report Copilot's review ({error:#})"
                            ))
                            .0,
                        );
                    }
                }
            }
            let mut snapshot = match pulls
                .review_threads(&share.name, &tip.id, !rounds.loaded)
                .await
            {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    let note =
                        crate::redact::redact(&format!("couldn't read review comments: {error:#}"))
                            .0;
                    if review_note != note {
                        last_wait.clear();
                    }
                    report(&mut review_note, &note, Waiting::Github);
                    None
                }
            };
            if let Some(snapshot) = &mut snapshot {
                rounds.sync(snapshot);
                // Rounds act only on comments from those the requester and the folder's owner
                // chose; a person acts on the rest (#1213).
                if !ask.comments_off {
                    let asked = plan_reviewers
                        .iter()
                        .map(String::as_str)
                        .chain(reviewing.iter().copied())
                        .chain(approvals_watch.asked_people());
                    snapshot.hold_others(&self.review_from(id, &share.name, ask, asked));
                }
            }
            if unasked_push && rounds.loaded {
                unasked_push = false;
                if !rounds.exhausted() {
                    copilot = self
                        .pull_copilot(pulls, id, task_id, share, opened, Some(&head), boss_copilot)
                        .await;
                    copilot_head.clone_from(&head);
                    last_wait.clear();
                    continue;
                }
            }
            let mut pushed = None;
            let mut waiting: Vec<(String, Waiting)> = Vec::new();
            let mut can_retry = false;
            // The boss's merge queue asks for the base merged in, though nothing conflicts.
            let requested =
                (!ask.update_off && now.conflict.is_none() && update_asked.load(Ordering::SeqCst))
                    .then(|| {
                        now.base.as_ref().map(|base| Conflict {
                            id: tip.id.clone(),
                            base: base.clone(),
                            base_commit: String::new(),
                            branch: tip.branch.clone(),
                            head_commit: tip.commit.clone(),
                        })
                    })
                    .flatten();
            let conflict = now
                .conflict
                .as_ref()
                .filter(|conflict| conflict.head_commit == head)
                .or(requested.as_ref());
            // The head GitHub says conflicts can't merge: a round's merge replaces it, and CI
            // runs again there. Its runs would only hold runners until then (#1145).
            let conflicting = now
                .conflict
                .as_ref()
                .filter(|conflict| conflict.head_commit == head);
            if let Some(conflicting) = conflicting
                && !ask.ci_cancel_off
                && cancelled_heads.insert(head.clone())
            {
                let short: String = head.chars().take(7).collect();
                match pulls.cancel_ci(&share.name, opened.number, &head).await {
                    Ok(0) => {}
                    Ok(_) => {
                        let note = format!(
                            "CI on `{short}` cancelled: the pull request conflicts with {}",
                            conflicting.base
                        );
                        progress(&note);
                        statuses.set(&head, CommitStatus::Pending, &note).await;
                        last_wait.clear();
                    }
                    Err(error) => progress(
                        &crate::redact::redact(&format!(
                            "couldn't cancel CI on `{short}`, which conflicts with {}: {error:#}",
                            conflicting.base
                        ))
                        .0,
                    ),
                }
            }
            if !ask.update_off
                && let Some(conflict) = conflict
            {
                // GitHub's baseRefOid need not follow the base branch's head.
                match self
                    .fetch_pull_branch(pulls, id, share, &conflict.base)
                    .await
                {
                    Ok(base) => {
                        let retry = tried
                            .entry((head.clone(), base.commit.clone()))
                            .or_default();
                        if retry_requested && retry.already_tried() {
                            retry_requested = false;
                            *retry = RetryRound::default();
                        }
                        if let Some(wait) = retry.waiting() {
                            report_retry(wait, &mut last_wait, &mut poll_after);
                            continue;
                        }
                        if !retry.done {
                            last_wait.clear();
                            let what = format!("Merge {} into {}", conflict.base, conflict.branch);
                            let round = self.update_pull_branch(
                                pulls,
                                id,
                                task_id,
                                share,
                                opened,
                                conflict,
                                requested.is_some(),
                                base,
                                &ask.commit,
                                signed,
                                retry,
                                boss,
                                merger,
                                &mut statuses,
                            );
                            let round = match unless_paused(&mut paused, round).await {
                                Ok(round) => round,
                                Err(began) => {
                                    if began {
                                        // Resumed, it merges the base in again in a new round.
                                        *retry = RetryRound::default();
                                        let kind = if requested.is_some() {
                                            "update"
                                        } else {
                                            "conflict update"
                                        };
                                        let stopped = format!("{kind} with {}", conflict.base);
                                        report(
                                            &mut last_wait,
                                            &paused_note(Some(&stopped)),
                                            Waiting::Person,
                                        );
                                        dropped = Some(stopped);
                                    }
                                    continue;
                                }
                            };
                            pushed = round;
                            if let Some(commit) = &pushed {
                                pushed_round = Some((commit.clone(), what));
                            }
                            if !retry.done {
                                report_retry(retry.scheduled(), &mut last_wait, &mut poll_after);
                                continue;
                            }
                        }
                        if requested.is_some() {
                            update_asked.store(false, Ordering::SeqCst);
                        }
                        can_retry = retry.needs_person;
                    }
                    Err(error) => waiting.push((
                        crate::redact::redact(&format!(
                            "the base branch `{}` to be fetched ({error:#})",
                            conflict.base
                        ))
                        .0,
                        Waiting::Github,
                    )),
                }
            }
            if pushed.is_none()
                && !ask.comments_off
                && let Some(snapshot) = &snapshot
            {
                let before = review_note.clone();
                let polled = self.poll_pull_reviews(
                    pulls,
                    id,
                    task_id,
                    share,
                    opened,
                    tip,
                    &ask.commit,
                    signed,
                    &mut rounds,
                    &mut review_note,
                    snapshot,
                    &mut statuses,
                    &mut waiting,
                    &mut retry_requested,
                    &mut retrying_reviews,
                    merger,
                );
                let polled = match unless_paused(&mut paused, polled).await {
                    Ok(polled) => polled,
                    Err(began) => {
                        if began {
                            // Resumed, it addresses the comments in a new round, which says so.
                            review_note.clear();
                            let stopped = "review round".to_owned();
                            report(
                                &mut last_wait,
                                &paused_note(Some(&stopped)),
                                Waiting::Person,
                            );
                            dropped = Some(stopped);
                        }
                        continue;
                    }
                };
                match polled {
                    Ok(ReviewPoll::NoChange) => {}
                    Ok(ReviewPoll::NeedsPerson) => can_retry = true,
                    Ok(ReviewPoll::Pushed(commit)) => {
                        pushed_round = Some((commit.clone(), "Address review comments".into()));
                        pushed = Some(commit);
                    }
                    Ok(ReviewPoll::RefreshHead) => continue,
                    Err(wait) => {
                        report_retry(&wait, &mut last_wait, &mut poll_after);
                        continue;
                    }
                }
                if before != review_note {
                    last_wait.clear();
                }
            }
            let ci_stalled = rounds.ci_needs_person(&head);
            let mut ci_needs_person = false;
            // While the head conflicts, resolving that comes first: CI runs again on the result.
            if pushed.is_none()
                && !ask.ci_off
                && conflicting.is_none()
                && now.checks_pending_or_failed
                && (rounds.can_fix_ci(&head) || ci_stalled)
            {
                match pulls.failed_check(&share.name, opened.number, &head).await {
                    // A particular failed check can need a person even while other checks run.
                    Ok(Some(_)) if ci_stalled && !retry_requested => ci_needs_person = true,
                    // GitHub hasn't reported the re-run yet: the wait for checks names it.
                    Ok(Some(check))
                        if rounds
                            .ci_rerun(&head, &check.name)
                            .is_some_and(|rerun| check.rerun_pending(rerun)) =>
                    {
                        ci_note.clear();
                    }
                    Ok(Some(check)) => {
                        // Named before its retry record is borrowed from the rounds.
                        let round = rounds.ci_round();
                        let rerun = rounds.ci_rerun(&head, &check.name).cloned();
                        let retry = rounds.ci_retries.entry(head.clone()).or_default();
                        if ci_stalled {
                            *retry = RetryRound::requested();
                        }
                        retry_requested = false;
                        if let Some(wait) = retry.waiting() {
                            report_retry(wait, &mut last_wait, &mut poll_after);
                            continue;
                        }
                        let fixed = self.fix_pull_ci(
                            pulls,
                            id,
                            task_id,
                            share,
                            opened,
                            tip,
                            now.base.as_deref(),
                            &ask.commit,
                            signed,
                            &check,
                            rerun.as_ref(),
                            &round,
                            merger,
                            retry,
                            &mut statuses,
                        );
                        let fixed = match unless_paused(&mut paused, fixed).await {
                            Ok(fixed) => fixed,
                            Err(began) => {
                                if began {
                                    // Resumed, it fixes the check in a new round.
                                    let stopped = format!("CI fix of `{}`", check.name);
                                    report(
                                        &mut last_wait,
                                        &paused_note(Some(&stopped)),
                                        Waiting::Person,
                                    );
                                    dropped = Some(stopped);
                                }
                                continue;
                            }
                        };
                        pushed = match fixed {
                            CiRound::Fixed(pushed) => pushed,
                            CiRound::Reran(rerun) => {
                                pushed_round = Some((head.clone(), rerun.note(&check.name)));
                                rounds.record_ci_rerun(&head, &check.name, rerun);
                                last_wait.clear();
                                continue;
                            }
                        };
                        if let Some(commit) = &pushed {
                            pushed_round =
                                Some((commit.clone(), format!("Fix CI: `{}`", check.name)));
                        }
                        if !retry.done {
                            report_retry(retry.scheduled(), &mut last_wait, &mut poll_after);
                            continue;
                        }
                        ci_needs_person = retry.needs_person;
                        if !retry.machine_exhausted() {
                            rounds.record_ci(&head);
                        }
                        last_wait.clear();
                    }
                    Ok(None) => ci_note.clear(),
                    Err(error) => {
                        let note = crate::redact::redact(&format!(
                            "couldn't read the pull request's required checks: {error:#}"
                        ))
                        .0;
                        if ci_note != note {
                            last_wait.clear();
                        }
                        report(&mut ci_note, &note, Waiting::Github);
                    }
                }
            }
            if ci_needs_person {
                can_retry = true;
                waiting.push(("a person to fix CI".to_owned(), Waiting::Person));
            }
            // A person's ask for another round no round above took.
            let retry_asked = retry_requested;
            retry_requested = false;
            if let Some(commit) = pushed {
                head = commit;
                approvals_watch.pushed(&head);
                if rounds.loaded {
                    if !rounds.exhausted() {
                        copilot = self
                            .pull_copilot(
                                pulls,
                                id,
                                task_id,
                                share,
                                opened,
                                Some(&head),
                                boss_copilot,
                            )
                            .await;
                        copilot_head.clone_from(&head);
                    }
                } else {
                    unasked_push = true;
                }
                last_wait.clear();
                retrying_reviews = false;
                continue; // Never report readiness from the snapshot before a push.
            }

            match snapshot.as_ref().map(|snapshot| snapshot.unresolved) {
                Some(0) => (),
                Some(1) => waiting.push(("1 unresolved review thread".to_owned(), Waiting::Person)),
                Some(n) => {
                    waiting.push((format!("{n} unresolved review threads"), Waiting::Person))
                }
                None => waiting.push((
                    "GitHub to confirm which review threads are unresolved".to_owned(),
                    Waiting::Github,
                )),
            }
            if let Some(why) = copilot_wait {
                waiting.push((why, Waiting::Github));
            }
            if can_retry && waiting.is_empty() {
                waiting.push((
                    "a person after the last maintenance round".to_owned(),
                    Waiting::Person,
                ));
            }
            // A reading that fails keeps the last one until GitHub answers again.
            approvals = approvals_watch
                .poll(
                    pulls,
                    &share.name,
                    opened.number,
                    now.base.as_deref(),
                    &tip.commit,
                    &plan_reviewers,
                )
                .await
                .or(approvals.take());
            // Why it asked again after its own push, said once on the pull request (#1208).
            if let Some(notice) = approvals_watch.take_notice()
                && let Err(error) = pulls.comment(&share.name, &tip.id, &notice).await
            {
                eprintln!(
                    "{}",
                    crate::redact::redact(&format!(
                        "couldn't say on pull request #{} why it asked for a review again: \
                         {error:#}",
                        opened.number
                    ))
                    .0
                );
            }
            // A draft is marked ready for review before its approvals: reviewers come then.
            let promote = ask.draft && now.can_mark_ready() && waiting.is_empty();
            if let Some(approvals) = &approvals {
                let missing = approvals.missing();
                waiting.extend(missing.into_iter().map(|why| (why, Waiting::Person)));
            }
            let mut merge_wait = now.merge_wait();
            // No CI started on the head: in a repository without a CI workflow, as GitHub says
            // (#1153), the folder's owner may let the boss merge on the folder's checks, which
            // this agent runs on the head merged with its base.
            let no_checks = merge_wait == Some(crate::pulls::CHECKS_TO_START);
            let start_wait = pulls.checks_start_wait();
            let stalling = no_checks
                && head_seen
                    .as_ref()
                    .is_some_and(|(_, seen)| seen.elapsed() >= start_wait);
            let allowed = self
                .shares
                .lock()
                .unwrap()
                .get(&share.name)
                .is_some_and(|current| current.merge_without_ci);
            let opted = no_checks && waiting.is_empty() && merger.is_some() && allowed;
            if (opted || stalling) && has_ci.as_ref().is_none_or(|(at, _)| *at != tip.commit) {
                match pulls.has_workflows(&share.name).await {
                    Ok(has) => has_ci = Some((tip.commit.clone(), has)),
                    Err(error) if opted => waiting.push((
                        crate::redact::redact(&format!(
                            "GitHub to list the repository's workflows ({error:#})"
                        ))
                        .0,
                        Waiting::Github,
                    )),
                    Err(_) => {}
                }
            }
            let without_workflows = has_ci
                .as_ref()
                .is_some_and(|(at, has)| *at == tip.commit && !has);
            let mut without_ci = None;
            if opted && without_workflows {
                let short: String = tip.commit.chars().take(7).collect();
                let checked = no_ci.as_ref().filter(|(at, _)| *at == tip.commit);
                if checked.is_none_or(|(_, found)| retry_asked && found.is_err()) {
                    progress(&format!(
                        "this repository has no CI: running the folder's checks on `{short}` \
                         merged with its base"
                    ));
                    let found = self.check_without_ci(
                        pulls,
                        id,
                        task_id,
                        share,
                        tip,
                        now.base.as_deref(),
                        signed,
                        boss,
                        leftovers,
                    );
                    let found = match unless_paused(&mut paused, found).await {
                        Ok(found) => found,
                        Err(began) => {
                            if began {
                                // Resumed, it runs them again.
                                let stopped = format!("checks on `{short}` merged with its base");
                                report(
                                    &mut last_wait,
                                    &paused_note(Some(&stopped)),
                                    Waiting::Person,
                                );
                                dropped = Some(stopped);
                            }
                            continue;
                        }
                    };
                    let found = found.map_err(|error| {
                        crate::redact::redact(&format!(
                            "a person: this repository has no CI, and the folder's checks \
                             didn't pass on `{short}` merged with its base: {error:#}"
                        ))
                        .0
                    });
                    no_ci = Some((tip.commit.clone(), found));
                    last_wait.clear();
                    continue;
                }
                match checked.map(|(_, found)| found) {
                    Some(Ok(record)) => {
                        merge_wait = None;
                        without_ci = Some(record);
                    }
                    Some(Err(why)) => {
                        merge_wait = None;
                        can_retry = true;
                        waiting.push((why.clone(), Waiting::Person));
                    }
                    None => {}
                }
            }
            let announce =
                merge_wait.is_none() && waiting.is_empty() && !rounds.ready.contains(&tip.commit);
            // Don't act on a different head or merge state that arrived while polling reviews.
            if (promote || announce)
                && !pulls
                    .status(&share.name, opened.number)
                    .await
                    .is_ok_and(|current| {
                        current.head.as_ref() == Some(tip)
                            && if promote {
                                current.can_mark_ready()
                            } else {
                                let wait = current.merge_wait();
                                wait.is_none()
                                    || without_ci.is_some()
                                        && wait == Some(crate::pulls::CHECKS_TO_START)
                            }
                    })
            {
                report(
                    &mut last_wait,
                    "waiting for GitHub to confirm the pull request is ready",
                    Waiting::Github,
                );
                continue;
            }
            if promote {
                let note = match pulls.mark_ready(&share.name, &tip.id).await {
                    Ok(()) => "marked the draft ready for review; waiting for GitHub to confirm it can be merged".to_owned(),
                    Err(error) => crate::redact::redact(&format!("couldn't mark the draft ready for review: {error:#}")).0,
                };
                report(&mut last_wait, &note, Waiting::Github);
                continue;
            }
            // Without checks for a while, the head needs a person: one who knows whether the
            // repository has CI. It is never reported ready meanwhile.
            let mut stalled = None;
            if let Some(why) = merge_wait {
                if why == crate::pulls::CHECKS_TO_START && stalling {
                    let short: String = tip.commit.chars().take(7).collect();
                    let waited = crate::pulls::duration_words(start_wait);
                    let mut note = format!(
                        "no GitHub checks started on `{short}` in {waited}: merge it yourself if \
                         this repository has no CI"
                    );
                    if without_workflows {
                        let folder = &share.name;
                        note += &format!(
                            ". It has no CI workflow: add one with `proofkin repo add-ci {folder}`"
                        );
                        if !allowed {
                            note += &format!(
                                ", or let the boss merge on this agent's checks with `proofkin \
                                 share pull-requests {folder} --merge-without-ci`"
                            );
                        }
                    }
                    stalled = Some(note);
                } else {
                    let (why, kind) = merge_wait_on(why, &tip.commit, pushed_round.as_ref());
                    waiting.insert(0, (why, kind));
                }
            }
            if stalled.is_some() || !waiting.is_empty() {
                // A person, if anything it waits for needs one.
                let kind = if stalled.is_some()
                    || waiting.iter().any(|(_, kind)| *kind == Waiting::Person)
                {
                    Waiting::Person
                } else {
                    Waiting::Github
                };
                let reasons: Vec<&str> = waiting.iter().map(|(why, _)| why.as_str()).collect();
                let mut notes: Vec<String> = stalled.into_iter().collect();
                if !reasons.is_empty() {
                    notes.push(format!("waiting for {}", reasons.join("; ")));
                }
                let mut note = notes.join("; ");
                if can_retry {
                    note.push_str("; you can ask for another round");
                }
                // The threads no round acts on, for a person to (#1213).
                let held: Vec<crate::protocol::HeldReview> = match &snapshot {
                    Some(reviews) if kind == Waiting::Person && !ask.comments_off => {
                        reviews.held.iter().take(MAX_HELD_LISTED).cloned().collect()
                    }
                    _ => Vec::new(),
                };
                if last_wait != note || approvals != approvals_sent || held != held_sent {
                    let mut progress = pull_request_wait(opened, &note, kind);
                    progress.retry = can_retry;
                    progress.approvals = approvals.clone().map(Box::new);
                    approvals_sent.clone_from(&approvals);
                    progress.held_reviews.clone_from(&held);
                    held_sent = held;
                    if kind == Waiting::Person
                        && !ask.comments_off
                        && let Some(reviews) = &snapshot
                    {
                        progress.declined_reviews = reviews
                            .replied
                            .iter()
                            .filter_map(ReviewThread::worker_decline)
                            .collect();
                    }
                    self.send_progress(id, task_id, progress);
                    last_wait = note;
                }
                continue;
            }
            if announce {
                let result = async {
                    let body = reviews::ready_comment(&tip.commit, merger)?;
                    pulls.comment(&share.name, &tip.id, &body).await
                }
                .await;
                match result {
                    Ok(()) => {
                        rounds.ready.insert(tip.commit.clone());
                    }
                    Err(error) => {
                        // GitHub may have posted it even if we didn't get its reply.
                        rounds.loaded = false;
                        let note = crate::redact::redact(&format!(
                            "ready to merge; couldn't comment on GitHub: {error:#}"
                        ))
                        .0;
                        report(&mut last_wait, &note, Waiting::Merge);
                        continue;
                    }
                }
            }
            // Who merges it: the boss on its own, or the owner reading this in its web UI.
            let note = match (merger, without_ci) {
                (Some(boss), Some(record)) => format!(
                    "ready to merge: this repository has no CI, so {boss} merges it on {}",
                    crate::pulls::checks_without_ci(record, "this agent")
                ),
                _ => merger.map_or_else(
                    || "ready for you to merge".to_owned(),
                    |boss| format!("ready to merge: {boss} merges it once it's green"),
                ),
            };
            if last_wait != note || ready_head != tip.commit || approvals != approvals_sent {
                ready_head.clone_from(&tip.commit);
                approvals_sent.clone_from(&approvals);
                self.send_progress(
                    id,
                    task_id,
                    Progress {
                        ready_pull_request: Some(crate::protocol::ReadyPullRequest {
                            url: opened.url.clone(),
                            number: opened.number,
                            head: tip.commit.clone(),
                            without_ci: without_ci.cloned().map(Box::new),
                        }),
                        approvals: approvals.clone().map(Box::new),
                        ..pull_request_wait(opened, &note, Waiting::Merge)
                    },
                );
                last_wait = note;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn pull_copilot(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        head: Option<&str>,
        boss_asks: bool,
    ) -> Option<CopilotReview> {
        let (review, notice) = match pulls
            .copilot_review(&share.name, opened.number, head, boss_asks)
            .await
        {
            Ok((review, notice)) => (Some(review), notice),
            Err(error) => (
                None,
                Some(format!(
                    "couldn't check the Copilot review request: {error:#}"
                )),
            ),
        };
        if let Some(notice) = notice {
            let notice = crate::redact::redact(&notice).0;
            self.pull_wait(id, task_id, opened, &notice, Waiting::Github);
        }
        review
    }

    fn pull_progress(&self, id: &EndpointId, task_id: u64, opened: &Opened, note: &str) {
        self.send_progress(id, task_id, pull_request_progress(opened, note));
    }

    /// The step waits for `waiting`, outside this agent.
    fn pull_wait(
        &self,
        id: &EndpointId,
        task_id: u64,
        opened: &Opened,
        note: &str,
        waiting: Waiting,
    ) {
        self.send_progress(id, task_id, pull_request_wait(opened, note, waiting));
    }

    /// A maintenance round ended with `report`, as posted on the pull request. The step
    /// waits again, for `waiting`, saying `note`; the report goes with it as its last round,
    /// and `round` says what kind of round it was.
    #[allow(clippy::too_many_arguments)]
    fn pull_round_ended(
        &self,
        id: &EndpointId,
        task_id: u64,
        opened: &Opened,
        note: &str,
        waiting: Waiting,
        report: &str,
        round: crate::retro::PullRound,
    ) {
        self.send_progress(
            id,
            task_id,
            Progress {
                last_round: Some(report.to_owned()),
                pull_round: Some(round),
                ..pull_request_wait(opened, note, waiting)
            },
        );
    }

    /// The GitHub accounts whose review comments the rounds of pull request step `ask`
    /// from `requester` act on, besides Copilot's and this agent's own (#1213): the
    /// requester's, the reviewers the step asked (`asked`) and those folder `share`'s owner
    /// names (`proofkin share pull-requests --review-from`).
    fn review_from<'a>(
        &self,
        requester: &EndpointId,
        share: &str,
        ask: &PullRequestAsk,
        asked: impl Iterator<Item = &'a str>,
    ) -> Vec<String> {
        let mut logins: Vec<String> = ask.requester_github.iter().cloned().collect();
        let listed = self
            .trust
            .lock()
            .unwrap()
            .get(requester)
            .and_then(|peer| peer.github.clone());
        logins.extend(listed);
        logins.extend(asked.map(str::to_owned));
        if let Some(live) = self.shares.lock().unwrap().get(share) {
            logins.extend(live.review_from.iter().cloned());
        }
        logins
    }

    #[allow(clippy::too_many_arguments)]
    async fn poll_pull_reviews(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        tip: &PullHead,
        original: &str,
        signed: &Evidence,
        rounds: &mut MaintenanceRounds,
        last_note: &mut String,
        reviews: &ReviewThreads,
        statuses: &mut PullStatuses<'_>,
        waiting: &mut Vec<(String, Waiting)>,
        retry_requested: &mut bool,
        retrying: &mut bool,
        merger: Option<&str>,
    ) -> Result<ReviewPoll, RetryWait> {
        let ignored = match reviews.ignored {
            0 => String::new(),
            1 => "; 1 review thread from another account left alone".into(),
            n => format!("; {n} review threads from other accounts left alone"),
        };
        let held = match reviews.held.len() {
            0 => String::new(),
            1 => "; 1 review thread with another collaborator's comments left for you".into(),
            n => format!("; {n} review threads with other collaborators' comments left for you"),
        };
        let previously_reported = !last_note.is_empty();
        // `waiting` is None while it works on the threads.
        let mut report = |note: &str, waiting: Option<Waiting>| {
            let note = format!("{}{ignored}{held}", crate::redact::redact(note).0);
            if *last_note != note {
                match waiting {
                    Some(waiting) => self.pull_wait(id, task_id, opened, &note, waiting),
                    None => self.pull_progress(id, task_id, opened, &note),
                }
                *last_note = note;
            }
        };
        let mut pending: Vec<_> = reviews
            .candidates
            .iter()
            .filter(|thread| !rounds.tried(thread))
            .collect();
        let needs_you = match reviews.unresolved {
            0 => "waiting for it to be merged".to_owned(),
            1 => "1 review thread needs you".to_owned(),
            n => format!("{n} review threads need you"),
        };
        let needs_you_kind = if reviews.unresolved == 0 {
            Waiting::Github
        } else {
            Waiting::Person
        };
        let exhausted = rounds.exhausted();
        let no_model = self
            .executor
            .as_deref()
            .is_none_or(|e| e.providers().is_empty());
        let can_retry =
            !no_model && (!reviews.candidates.is_empty() || !reviews.replied.is_empty());
        let stalled = pending.is_empty() || exhausted || rounds.review_retry(&pending).done;
        let manual = *retrying || (*retry_requested && can_retry && stalled);
        if manual {
            pending = reviews.candidates.iter().chain(&reviews.replied).collect();
        }
        if pending.is_empty() {
            *retrying = false;
            if reviews.unresolved > 0 || reviews.ignored > 0 || previously_reported {
                report(&needs_you, Some(needs_you_kind));
            }
            return Ok(if can_retry {
                ReviewPoll::NeedsPerson
            } else {
                ReviewPoll::NoChange
            });
        }
        let blocked = if exhausted && !manual {
            Some("the pull request's maintenance rounds are used up")
        } else if no_model {
            Some("this agent serves no model provider")
        } else {
            None
        };
        if let Some(reason) = blocked {
            let locations: Vec<_> = pending.iter().map(|thread| thread.location()).collect();
            let note = format!(
                "a person to address {} ({reason})",
                conflicts_named(&locations)
            );
            waiting.push((crate::redact::redact(&note).0, Waiting::Person));
            report(&needs_you, Some(needs_you_kind));
            *retrying = false;
            return Ok(if no_model {
                ReviewPoll::NoChange
            } else {
                ReviewPoll::NeedsPerson
            });
        }
        // Named before its retry record is borrowed from the rounds.
        let round = rounds.review_round();
        let retry = rounds.review_retry(&pending);
        if manual && !*retrying {
            *retry = RetryRound::default();
            *retrying = true;
            *retry_requested = false;
        }
        if let Some(wait) = retry.waiting() {
            return Err(wait.clone());
        }
        if retry.done {
            *retrying = false;
            return Ok(ReviewPoll::NeedsPerson);
        }
        // The head and threads are read separately; a push can land between them.
        let base = match pulls.status(&share.name, opened.number).await {
            Ok(current) if current.head.as_ref() == Some(tip) => current.base,
            Ok(_) => {
                report(
                    "waiting for GitHub to confirm the head before addressing reviews",
                    Some(Waiting::Github),
                );
                return Ok(ReviewPoll::RefreshHead);
            }
            Err(error) => {
                report(
                    &format!("couldn't confirm the head before addressing reviews: {error:#}"),
                    Some(Waiting::Github),
                );
                return Ok(ReviewPoll::RefreshHead);
            }
        };
        report(
            &format!("{round}: addressing {} review comments", pending.len()),
            None,
        );
        let (head, summary, count, needs_person) = match self
            .address_pull_reviews(
                pulls,
                id,
                task_id,
                share,
                opened,
                tip,
                base.as_deref(),
                original,
                signed,
                &pending,
                &round,
                retry,
                statuses,
            )
            .await
        {
            Ok((head, summary, needs_person)) => (head, summary, true, needs_person),
            Err(error) if retry.defer(&error, pulls) => {
                return Err(retry.scheduled().clone());
            }
            Err(error) => {
                let summary = format!("review comments need a person: {error:#}");
                statuses
                    .set(&tip.commit, CommitStatus::Failure, &summary)
                    .await;
                (None, summary, !error.is::<MachineStop>(), true)
            }
        };
        *retrying = false;
        let basis = pull_work_basis(original, &tip.commit, head.as_deref(), merger);
        let summary = format!("{summary}\n\n{basis}");
        let summary = crate::redact::redact(&summary).0;
        let body = if count {
            format!("{summary}\n\n{}", rounds.start(&pending).marker())
        } else {
            summary.clone()
        };
        let posted = match pulls.comment(&share.name, &tip.id, &body).await {
            Ok(()) => summary.clone(),
            Err(error) => format!("{summary}; couldn't comment on GitHub: {error:#}"),
        };
        // The round's report goes with the step's wait: for the pushed changes' checks, or a
        // person (for the threads it couldn't address, or declined).
        let (note, kind) = match &head {
            Some(commit) => (
                pushed_wait(commit, "Address review comments"),
                Waiting::Github,
            ),
            None => (
                summary.lines().next().unwrap_or_default().to_owned(),
                Waiting::Person,
            ),
        };
        let note = format!("{note}{ignored}");
        let round = crate::retro::PullRound::review(head.is_some());
        self.pull_round_ended(id, task_id, opened, &note, kind, &posted, round);
        *last_note = note;
        Ok(match head {
            Some(commit) => ReviewPoll::Pushed(commit),
            None if needs_person => ReviewPoll::NeedsPerson,
            None => ReviewPoll::NoChange,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn address_pull_reviews(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        tip: &PullHead,
        base: Option<&str>,
        original: &str,
        signed: &Evidence,
        threads: &[&ReviewThread],
        round: &str,
        retry: &mut RetryRound,
        statuses: &mut PullStatuses<'_>,
    ) -> Result<(Option<String>, String, bool)> {
        let plural = if threads.len() == 1 { "" } else { "s" };
        statuses
            .set(
                &tip.commit,
                CommitStatus::Pending,
                &format!("Addressing {} review comment{plural}", threads.len()),
            )
            .await;
        let _slot = self.take_slot(id, task_id, Some(&share.name)).await;
        let (access, active) = self.pull_update_access(id, share)?;
        let (repo, creds) = pulls.merge_repository(&share.name).await?;
        if repo.path.canonicalize()? != share.path.canonicalize()? {
            bail!("the linked clone isn't the shared folder");
        }
        let mut wt = Worktree::for_pull_request(
            &repo.path,
            &self.worktrees_dir.join(&share.name),
            &tip.branch,
            &tip.commit,
        )
        .await?;
        wt.commit_as_owner(self.commit_author.as_deref()).await;
        let _workspace = self.workspaces.worktree(&wt.path, statuses.leftovers);
        let merged = Self::merge_pull_base(&repo, &creds, &mut wt, base).await?;
        let result = self
            .run_pull_task(
                id,
                task_id,
                access,
                &active,
                &wt,
                PullTask::Reviews(threads),
                round,
                signed,
                retry,
                pulls.maintenance_check_timeout(),
            )
            .await?;

        let current = pulls.status(&share.name, opened.number).await?;
        if current.head.as_ref() != Some(tip) {
            bail!("the pull request closed or its head changed while addressing comments");
        }
        let current = pulls
            .review_threads(&share.name, &tip.id, false)
            .await?
            .context("the pull request's review threads are no longer available")?;
        if !threads
            .iter()
            .all(|thread| current.candidates.contains(thread) || current.replied.contains(thread))
        {
            bail!("the threads changed while the model was addressing them");
        }
        let (still_allowed, _) = self.pull_update_access(id, share)?;
        if still_allowed < access {
            bail!("the requester's access changed while addressing comments");
        }
        let fixed_count = result
            .answers
            .iter()
            .filter(|a| a.answer == Decision::Fixed)
            .count();
        let addressed = format!(
            "Addressed review comments: {fixed_count} fixed, {} declined",
            result.answers.len() - fixed_count,
        );
        let mut problems = Vec::new();
        let commit = if fixed_count > 0 {
            let message = authorship::with_trailers("Address review comments", &result.ai);
            let commit = wt.commit_pull_changes(&result.tree, &message).await?;
            creds
                .push_pr_commit(&repo, &tip.branch, &tip.commit, merged.as_deref(), &commit)
                .await?;
            if let Err(error) =
                Self::record_pull_update(&wt, opened.number, original, &commit).await
            {
                problems.push(format!("couldn't advance the local branch: {error:#}"));
            }
            statuses
                .set(&commit, CommitStatus::Success, &addressed)
                .await;
            Some(commit)
        } else {
            None
        };
        let mut fixed = Vec::new();
        let mut declined = Vec::new();
        let mut declined_human = false;
        for (thread, answer) in threads.iter().zip(result.answers) {
            let location = thread.location();
            let reply = answer.reply.trim();
            let (body, resolve) = match answer.answer {
                Decision::Fixed => {
                    fixed.push(location);
                    let short: String = commit
                        .as_deref()
                        .expect("fixed answers have a commit")
                        .chars()
                        .take(7)
                        .collect();
                    (format!("Fixed in `{short}`: {reply}"), true)
                }
                Decision::Declined => {
                    declined.push(location);
                    declined_human |= !thread.copilot;
                    (format!("Not changed: {reply}"), thread.copilot)
                }
            };
            let body = crate::redact::redact(&body).0;
            if let Err(error) = pulls.reply_to_review(&share.name, &thread.id, &body).await {
                problems.push(format!(
                    "couldn't reply to {}: {error:#}",
                    conflicts_named(std::slice::from_ref(&thread.path))
                ));
            } else if resolve
                && let Err(error) = pulls.resolve_review(&share.name, &thread.id).await
            {
                problems.push(format!(
                    "couldn't resolve {}: {error:#}",
                    conflicts_named(std::slice::from_ref(&thread.path))
                ));
            }
        }
        let mut summary = format!("{addressed}. {}", result.details);
        if let (Some(merge), Some(_)) = (&merged, &commit) {
            summary += &merged_base_note(base, merge);
        }
        if !fixed.is_empty() {
            summary += &format!("\n\nFix locations: {}.", conflicts_named(&fixed));
        }
        if !declined.is_empty() {
            summary += &format!("\n\nDeclined: {}.", conflicts_named(&declined));
        }
        if commit.is_none() && declined_human {
            problems.push(reviews::DECLINED_THREADS.to_owned());
        }
        if commit.is_none() {
            let state = if problems.is_empty() {
                CommitStatus::Success
            } else {
                summary = format!(
                    "review comments need a person: {}

{summary}",
                    problems.join("; "),
                );
                CommitStatus::Failure
            };
            statuses.set(&tip.commit, state, &summary).await;
        } else if !problems.is_empty() {
            summary += &format!("\n\nreview comments need a person: {}", problems.join("; "));
        }
        Ok((commit, summary, !problems.is_empty()))
    }

    #[allow(clippy::too_many_arguments)]
    async fn fix_pull_ci(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        tip: &PullHead,
        base: Option<&str>,
        original: &str,
        signed: &Evidence,
        check: &FailedCheck,
        rerun: Option<&CiRerun>,
        round: &str,
        merger: Option<&str>,
        retry: &mut RetryRound,
        statuses: &mut PullStatuses<'_>,
    ) -> CiRound {
        let report = |note: &str| self.pull_progress(id, task_id, opened, note);
        let redact = |text: &str| crate::redact::redact(text).0;
        let job = &check.name;
        report(&format!("{round}: fixing failed check `{job}`"));
        statuses
            .set(
                &tip.commit,
                CommitStatus::Pending,
                &format!("Fixing CI: {job}"),
            )
            .await;
        // What the round's report says of a re-run, when the job failed for GitHub's reasons.
        let mut reran = rerun.map(|rerun| rerun.tried(job));
        let result = async {
            self.pull_update_access(id, share)?;
            let (repo, creds) = pulls.merge_repository(&share.name).await?;
            if repo.path.canonicalize()? != share.path.canonicalize()? {
                bail!("the linked clone isn't the shared folder");
            }
            // Read the log before taking a model slot: it can wait up to 10 minutes for it.
            let log = check.log(&repo, &creds).await?;
            report(&format!("{round}: {} for failed check `{job}`", log.source));
            // No change fixes a failure of GitHub's: its jobs run again once instead.
            if rerun.is_none()
                && let Some(why) = crate::pulls::ci::github_failure(&log.text)
            {
                match check.rerun(&repo, &creds, why.clone()).await? {
                    Some(rerun) => return Ok(CiWork::Reran(rerun)),
                    None => {
                        reran = Some(format!(
                            "It failed for GitHub's reasons ({why}), but its run was re-run \
                             before, so it wasn't re-run again."
                        ));
                    }
                }
            }
            let _slot = self.take_slot(id, task_id, Some(&share.name)).await;
            let (access, active) = self.pull_update_access(id, share)?;
            let mut wt = Worktree::for_pull_request(
                &repo.path,
                &self.worktrees_dir.join(&share.name),
                &tip.branch,
                &tip.commit,
            )
            .await?;
            wt.commit_as_owner(self.commit_author.as_deref()).await;
            let _workspace = self.workspaces.worktree(&wt.path, statuses.leftovers);
            let (merged, base_commit) =
                Self::merge_pull_base_at(&repo, &creds, &mut wt, base).await?;
            let caused = match &base_commit {
                Some(commit) => Self::ci_failure_caused(&wt, commit, &log.text).await,
                None => None,
            };
            let fixed = self
                .run_pull_task(
                    id,
                    task_id,
                    access,
                    &active,
                    &wt,
                    PullTask::Ci(check, &log.text, caused.as_deref(), &tip.commit),
                    round,
                    signed,
                    retry,
                    pulls.maintenance_check_timeout(),
                )
                .await?;
            let current = pulls.status(&share.name, opened.number).await?;
            if current.head.as_ref() != Some(tip) {
                bail!("the pull request closed or its head changed while fixing CI");
            }
            if self.pull_update_access(id, share)?.0 < access {
                bail!("the requester's access changed while fixing CI");
            }
            let message = authorship::with_trailers(&format!("Fix CI: {job}"), &fixed.ai);
            let commit = wt.commit_pull_changes(&fixed.tree, &message).await?;
            let paths = wt
                .pull_changed_files(&commit)
                .await
                .context("listing the files changed by the CI fix")?;
            const MAX_FILES: usize = 30;
            let listed = paths.len().min(MAX_FILES);
            let mut files = conflicts_named(&paths[..listed]);
            if paths.len() > listed {
                files += &format!(", and {} more", paths.len() - listed);
            }
            creds
                .push_pr_commit(&repo, &tip.branch, &tip.commit, merged.as_deref(), &commit)
                .await?;
            let reason = fixed.ci_reason.map_or_else(
                || "The model gave no reason.".to_owned(),
                |reason| format!("Reason: {reason}"),
            );
            let mut source = log.source;
            source[..1].make_ascii_uppercase();
            let mut details = format!("{source}. ");
            if let Some(reran) = &reran {
                details += &format!("{reran} ");
            }
            details += &fixed.details;
            if let Some(merge) = &merged {
                details += &merged_base_note(base, merge);
            }
            if let Err(error) =
                Self::record_pull_update(&wt, opened.number, original, &commit).await
            {
                details += &format!(" Couldn't advance the local branch: {error:#}");
            }
            let summary = format!(
                "{}

{reason}

{}",
                redact(&format!("Fixed CI: `{job}`. Changed files: {files}.")),
                redact(&details),
            );
            Ok::<_, anyhow::Error>(CiWork::Fixed(commit, summary))
        }
        .await;
        let result = match result {
            Ok(CiWork::Reran(rerun)) => {
                let note = rerun.note(job);
                statuses
                    .set(
                        &tip.commit,
                        CommitStatus::Success,
                        &format!("Re-ran CI: {job}"),
                    )
                    .await;
                self.pull_wait(id, task_id, opened, &redact(&note), Waiting::Github);
                return CiRound::Reran(rerun);
            }
            Ok(CiWork::Fixed(commit, summary)) => Ok((commit, summary)),
            Err(error) => Err(error),
        };
        if result
            .as_ref()
            .is_err_and(|error| retry.defer(error, pulls))
        {
            return CiRound::Fixed(None);
        }
        retry.done = true;
        let (head, summary) = match result {
            Ok((commit, summary)) => {
                statuses
                    .set(&commit, CommitStatus::Success, &format!("Fixed CI: {job}"))
                    .await;
                (Some(commit), summary)
            }
            Err(error) => {
                let mut summary = redact(&format!("CI needs a person: `{job}`. {error:#}"));
                if let Some(reran) = &reran {
                    summary += &format!("\n\n{}", redact(reran));
                }
                // Keep the baseline note in the round report, not the commit status.
                let description = summary.lines().next().unwrap_or(&summary);
                statuses
                    .set(&tip.commit, CommitStatus::Failure, description)
                    .await;
                (None, summary)
            }
        };
        retry.needs_person = head.is_none();
        let marker = reviews::ci_marker(&tip.commit);
        let basis = pull_work_basis(original, &tip.commit, head.as_deref(), merger);
        let summary = format!("{summary}\n\n{basis}");
        let body = format!("{summary}\n\n{marker}");
        let comment = if retry.machine_exhausted() {
            &summary
        } else {
            &body
        };
        let posted = match pulls.comment(&share.name, &tip.id, comment).await {
            Ok(()) => summary.clone(),
            Err(error) => {
                let why = redact(&format!("{error:#}"));
                format!("{summary}; couldn't comment on GitHub: {why}")
            }
        };
        // The round's report goes with the step's wait: for the pushed fix's checks, or a person.
        let (note, waiting) = match &head {
            Some(commit) => (
                pushed_wait(commit, &format!("Fix CI: `{job}`")),
                Waiting::Github,
            ),
            None => (format!("CI needs a person: `{job}`"), Waiting::Person),
        };
        let round = crate::retro::PullRound::ci(job, head.is_some());
        self.pull_round_ended(id, task_id, opened, &note, waiting, &posted, round);
        CiRound::Fixed(head)
    }

    async fn record_pull_update(
        wt: &Worktree,
        number: u64,
        original: &str,
        commit: &str,
    ) -> Result<()> {
        let record = serde_json::to_string(&Updated {
            branch: wt.branch.clone(),
            signed: original.to_owned(),
            number,
        })?;
        wt.note_under(crate::worktree::PR_UPDATES_REF, commit, &record)
            .await?;
        wt.record_pull_commit(commit).await
    }

    async fn adopt_pull_request(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        ask: &PullRequestAsk,
        takeover: &crate::pulls::PullTakeover,
    ) -> Result<(Opened, String)> {
        let (repo, _) = pulls.merge_repository(&share.name).await?;
        if !takeover.pull.in_repo(&repo.host, &repo.slug) {
            bail!("the pull request isn't in the folder's linked repository");
        }
        let number = takeover.pull.number;
        let status = pulls.status(&share.name, number).await?;
        let tip = status
            .head
            .context("GitHub didn't report this pull request's head")?;
        if tip.branch != ask.branch {
            bail!("the pull request isn't for this step's branch");
        }
        let opened = Opened {
            number,
            url: takeover.pull.url.clone(),
            state: status.state,
            existed: true,
            proof: false,
        };
        if opened.state == "OPEN" {
            self.send_progress(
                id,
                task_id,
                Progress {
                    pull: Some((&opened).into()),
                    ..pull_request_progress(&opened, "checking the signed work before taking over")
                },
            );
            if self
                .inspect_pull_head(pulls, id, share, &tip, &ask.commit)
                .await?
                .is_none()
            {
                bail!(
                    "the branch no longer contains the signed work; cannot adopt pull request #{number}"
                );
            }
            let note = takeover.note(&self.name);
            self.pull_progress(id, task_id, &opened, &note);
            if takeover.from != self.name
                && let Err(error) = pulls
                    .comment(
                        &share.name,
                        &tip.id,
                        &format!("Proofkin {} {note}.", self.name),
                    )
                    .await
            {
                let why = crate::redact::redact(&format!("{error:#}")).0;
                self.pull_progress(
                    id,
                    task_id,
                    &opened,
                    &format!("{note}; couldn't comment on GitHub: {why}"),
                );
            }
        } else if !matches!(opened.state.as_str(), "MERGED" | "CLOSED") {
            bail!("GitHub didn't report whether pull request #{number} is open");
        }
        Ok((opened, tip.commit))
    }

    async fn inspect_pull_head(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        share: &Share,
        tip: &PullHead,
        signed: &str,
    ) -> Result<Option<String>> {
        let fetched = self
            .fetch_pull_branch(pulls, id, share, &tip.branch)
            .await?;
        if fetched.commit != tip.commit {
            bail!(
                "the fetched branch is at `{}`, not GitHub's reported head",
                fetched.commit
            );
        }
        crate::github::pull_head_author(&fetched.repo.path, signed, &fetched.commit).await
    }

    async fn fetch_pull_branch(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        share: &Share,
        branch: &str,
    ) -> Result<FetchedPullBranch> {
        self.pull_update_access(id, share)?;
        let (repo, creds) = pulls.merge_repository(&share.name).await?;
        if repo.path.canonicalize()? != share.path.canonicalize()? {
            bail!("the linked clone isn't the shared folder");
        }
        let commit = creds.fetch_pr_branch(&repo, branch).await?;
        Ok(FetchedPullBranch {
            repo,
            creds,
            commit,
        })
    }

    /// Merges the pull request's current base into a review or CI-fix round's worktree when
    /// the head lacks some of it, so the round works on and checks what CI builds. A base
    /// that conflicts is left to the conflict update.
    async fn merge_pull_base(
        repo: &Repo,
        creds: &GithubCredentials,
        wt: &mut Worktree,
        base: Option<&str>,
    ) -> Result<Option<String>> {
        Ok(Self::merge_pull_base_at(repo, creds, wt, base).await?.0)
    }

    /// [`Self::merge_pull_base`], also answering the fetched base commit.
    async fn merge_pull_base_at(
        repo: &Repo,
        creds: &GithubCredentials,
        wt: &mut Worktree,
        base: Option<&str>,
    ) -> Result<(Option<String>, Option<String>)> {
        let Some(base) = base else {
            return Ok((None, None));
        };
        let commit = creds.fetch_pr_branch(repo, base).await?;
        let subject = format!("Merge {base} into {}", wt.branch);
        let merged = wt.merge_base_first(&commit, &subject).await?;
        Ok((merged, Some(commit)))
    }

    /// Why the tests CI's `log` names plainly fail because of the pull request's change since
    /// `base`, the fetched base commit, if they do (see [`plainly_caused`]). It reads the
    /// change before the round's model runs.
    async fn ci_failure_caused(wt: &Worktree, base: &str, log: &str) -> Option<String> {
        const MAX_SOURCES: usize = 200;
        const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
        let (files, added) = match wt.pull_request_change(base).await {
            Ok(change) => change,
            Err(error) => {
                eprintln!("could not read the pull request's change: {error:#}");
                return None;
            }
        };
        let mut sources = Vec::new();
        for file in files
            .iter()
            .filter(|f| f.ends_with(".rs"))
            .take(MAX_SOURCES)
        {
            let path = wt.path.join(file);
            let small = tokio::fs::metadata(&path)
                .await
                .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_SOURCE_BYTES);
            if small && let Ok(text) = tokio::fs::read_to_string(&path).await {
                sources.push(text);
            }
        }
        plainly_caused(log, &files, &added, &sources)
    }

    #[allow(clippy::too_many_arguments)]
    async fn update_pull_branch(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        conflict: &Conflict,
        requested: bool,
        fetched: FetchedPullBranch,
        original: &str,
        signed: &Evidence,
        retry: &mut RetryRound,
        boss: &str,
        merger: Option<&str>,
        statuses: &mut PullStatuses<'_>,
    ) -> Option<String> {
        let FetchedPullBranch {
            repo,
            creds,
            commit: fetched,
        } = fetched;
        let progress = |note: &str| self.pull_progress(id, task_id, opened, note);
        let base = &conflict.base;
        let target = format!("{base} at `{fetched}`");
        let branch = &conflict.branch;
        let short: String = fetched.chars().take(7).collect();
        // A requested update brings the base in for the boss's merge queue, without a conflict.
        let kind = if requested {
            "update"
        } else {
            "conflict update"
        };
        let round = format!("{kind} with {base} at `{short}`");
        retry.done = true;
        progress(&format!("{kind}: merging {target} into {branch}"));
        statuses
            .set(
                &conflict.head_commit,
                CommitStatus::Pending,
                &format!("Merging {base}"),
            )
            .await;
        let mut files = String::new();
        // A round whose merge needs a fix commit: the resolution's failed attempts.
        let mut merge_failures: Vec<String> = Vec::new();
        let result = async {
            let _slot = self.take_slot(id, task_id, Some(&share.name)).await;
            let (access, active) = self.pull_update_access(id, share)?;
            let mut wt = Worktree::for_pull_request(
                &repo.path,
                &self.worktrees_dir.join(&share.name),
                branch,
                &conflict.head_commit,
            )
            .await?;
            wt.commit_as_owner(self.commit_author.as_deref()).await;
            let _workspace = self.workspaces.worktree(&wt.path, statuses.leftovers);
            let Some(mut merge) = wt.merge_base(&fetched).await? else {
                return Ok(None);
            };
            let message = wt.commit_message(original).await.unwrap_or_default();
            let stem = crate::pulls::claims::file_stem(&message, opened.number);
            let moved = wt.settle_claims(&mut merge, &fetched, &stem).await?;
            let moved_note = moved.as_ref().map(|moved| moved.summary(base));
            files = conflicts_named(&merge.conflicts);
            let subject = format!("Merge {base} into {branch}");
            let round_checks = pull_round_checks(signed, &active, access, None, &[]).0;
            let checks = merge_round_checks(round_checks, &active).0.join(", ");
            // The merge commit a fix commit was made on, when the merge needed one.
            let mut fixed_merge = None;
            let resolved;
            // The merge commit's message: with the AI trailers when the model resolved its
            // conflicts (#1208).
            let mut merge_message = subject.clone();
            let (tree, note, finished, unverified) = if merge.conflicts.is_empty() {
                let (markers, outside) = wt.stage_resolution(&merge).await?;
                if !markers.is_empty() {
                    bail!("the merge adds conflict markers");
                }
                if !outside.is_empty() {
                    return Err(OutsideConflicts {
                        resolution: false,
                        files: outside,
                    }
                    .into());
                }
                let tree = wt.resolution_tree().await?;
                // The merge queue merges what CI tests next: check that it still builds.
                let unverified = if requested {
                    self.check_clean_merge(
                        id,
                        task_id,
                        access,
                        &active,
                        &wt,
                        signed,
                        retry,
                        pulls.maintenance_check_timeout(),
                    )
                    .await?
                } else {
                    None
                };
                resolved = format!("Merged {target} into {branch} cleanly and pushed.");
                if moved.is_some() {
                    (
                        tree,
                        format!("Merged {target} into {branch} and pushed."),
                        format!("Merged {base}; claims moved to a file of their own"),
                        unverified,
                    )
                } else {
                    (
                        tree,
                        resolved.clone(),
                        format!("Merged {base} cleanly"),
                        unverified,
                    )
                }
            } else {
                let paths = merge.conflicts.join(", ");
                let mut pending = format!("Merging {base}: resolving conflicts in {paths}");
                if !checks.is_empty() {
                    pending += &format!(", then {checks}");
                }
                statuses
                    .set(&conflict.head_commit, CommitStatus::Pending, &pending)
                    .await;
                let resolution = self
                    .run_pull_task(
                        id,
                        task_id,
                        access,
                        &active,
                        &wt,
                        PullTask::Conflicts(&merge),
                        &round,
                        signed,
                        retry,
                        pulls.maintenance_check_timeout(),
                    )
                    .await?;
                merge_message = authorship::with_trailers(&subject, &resolution.ai);
                resolved =
                    format!("Merged {target} into {branch} and pushed after resolving {files}.");
                (
                    resolution.tree,
                    format!("{resolved} {}", resolution.details),
                    if checks.is_empty() {
                        format!("Merged {base}; conflicts resolved")
                    } else {
                        format!("Merged {base}; {checks} passed")
                    },
                    resolution.unverified,
                )
            };
            let (tree, mut note, finished) = match unverified {
                None => (tree, note, finished),
                Some(unverified) => {
                    // The merge commit keeps only the resolution; a fix commit on it may
                    // change any file, as a CI fix does.
                    let merge_commit = wt.commit_merge(&tree, &fetched, &merge_message).await?;
                    wt.continue_from(&merge_commit).await?;
                    merge_failures = std::mem::take(&mut retry.failures);
                    let fix = self
                        .run_pull_task(
                            id,
                            task_id,
                            access,
                            &active,
                            &wt,
                            PullTask::Fix(base, &unverified),
                            &round,
                            signed,
                            retry,
                            pulls.maintenance_check_timeout(),
                        )
                        .await;
                    let fixed = match fix {
                        Ok(fixed) => fixed,
                        Err(error) if error.is::<MachineStop>() => return Err(error),
                        Err(error) => {
                            let outside: Vec<String> = wt
                                .staged_changes()
                                .await
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|path| !merge.conflicts.contains(path))
                                .collect();
                            let changed = if outside.is_empty() {
                                "no files".to_owned()
                            } else {
                                conflicts_named(&outside)
                            };
                            let where_ = if merge.conflicts.is_empty() {
                                ""
                            } else {
                                " outside the conflicts"
                            };
                            bail!(
                                "the fix after the merge changed {changed}{where_}, and {error:#}"
                            );
                        }
                    };
                    let message = authorship::with_trailers(
                        &format!("Fix the merge of {base} into {branch}"),
                        &fixed.ai,
                    );
                    let commit = wt.commit_pull_changes(&fixed.tree, &message).await?;
                    let paths = wt
                        .pull_changed_files(&commit)
                        .await
                        .context("listing the files changed by the merge's fix commit")?;
                    const MAX_FILES: usize = 30;
                    let listed = paths.len().min(MAX_FILES);
                    let mut changed = conflicts_named(&paths[..listed]);
                    if paths.len() > listed {
                        changed += &format!(", and {} more", paths.len() - listed);
                    }
                    let why = merge_failures
                        .last()
                        .and_then(|why| why.lines().next())
                        .unwrap_or("its checks failed")
                        .trim()
                        .to_owned();
                    let reason = fixed.ci_reason.map_or_else(
                        || "The model gave no reason.".to_owned(),
                        |reason| format!("Reason: {reason}"),
                    );
                    let short: String = commit.chars().take(7).collect();
                    fixed_merge = Some(merge_commit);
                    (
                        commit,
                        format!(
                            "{resolved} The merge alone didn't pass ({why}), so a fix commit \
                             follows it.\n\nFix commit `{short}` changed: {changed}. \
                             {reason}\n\n{}",
                            fixed.details
                        ),
                        format!("Merged {base}; {checks} passed after a fix commit"),
                    )
                }
            };
            if let Some(moved) = moved_note {
                note += &format!("\n\n{moved}");
            }
            // Recheck that the same branches and head still conflict, or for a requested
            // update that the head and base are still the same. The push lease only protects
            // the head, not a closed or retargeted pull request.
            let current = pulls.status(&share.name, opened.number).await?;
            let current_ok = if requested {
                current.state == "OPEN"
                    && current.base.as_deref() == Some(conflict.base.as_str())
                    && current.head.is_some_and(|now| {
                        now.id == conflict.id
                            && now.branch == conflict.branch
                            && now.commit == conflict.head_commit
                    })
            } else {
                current.conflict.is_some_and(|now| {
                    now.id == conflict.id
                        && now.base == conflict.base
                        && now.branch == conflict.branch
                        && now.head_commit == conflict.head_commit
                })
            };
            if !current_ok {
                return Ok(None);
            }
            // After a fix commit, `tree` is that commit, made on the merge commit.
            let commit = if fixed_merge.is_some() {
                tree
            } else {
                wt.commit_merge(&tree, &fetched, &merge_message).await?
            };
            self.pull_update_access(id, share)?;
            creds
                .push_pr_commit(
                    &repo,
                    branch,
                    &conflict.head_commit,
                    fixed_merge.as_deref(),
                    &commit,
                )
                .await?;
            let local = Self::record_pull_update(&wt, opened.number, original, &commit)
                .await
                .err();
            statuses
                .set(&commit, CommitStatus::Success, &finished)
                .await;
            Ok::<_, anyhow::Error>(Some((commit, note, local)))
        }
        .await;
        if result
            .as_ref()
            .is_err_and(|error| retry.defer(error, pulls))
        {
            // The next try starts again from the merge, after the resolution's attempts.
            if !merge_failures.is_empty() {
                retry.failures = merge_failures;
            }
            return None;
        }
        let failures = std::mem::take(&mut retry.failures);
        let (head, note, report) = match result {
            Ok(Some((commit, note, local))) => {
                let report = match local {
                    Some(error) => format!("{note} Couldn't advance the local branch: {error:#}"),
                    None => note.clone(),
                };
                (Some(commit), note, report)
            }
            Ok(None) if requested => {
                self.pull_wait(
                    id,
                    task_id,
                    opened,
                    &format!(
                        "the branch already contains {target}, or its head moved; waiting for \
                         GitHub"
                    ),
                    Waiting::Github,
                );
                return None;
            }
            Ok(None) => {
                statuses
                    .set(
                        &conflict.head_commit,
                        CommitStatus::Failure,
                        "Merge stopped: the reported conflict is out of date",
                    )
                    .await;
                self.pull_wait(
                    id,
                    task_id,
                    opened,
                    &format!(
                        "the reported conflict is out of date; waiting for GitHub (tried {target})"
                    ),
                    Waiting::Github,
                );
                return None;
            }
            Err(error) => {
                let where_ = if files.is_empty() {
                    String::new()
                } else {
                    format!(" in {files}")
                };
                let what = if files.is_empty() && requested {
                    format!("merging {base}")
                } else {
                    format!("conflicts with {base}{where_}")
                };
                statuses
                    .set(
                        &conflict.head_commit,
                        CommitStatus::Failure,
                        &format!("Merge needs a person: {what}. {error:#}"),
                    )
                    .await;
                let note = if files.is_empty() && requested {
                    format!("merging {target} needs a person")
                } else {
                    format!("conflicts with {target}{where_}: they need resolving by hand")
                };
                let model_failed = failures.last().is_some_and(|why| why == MODEL_UNFINISHED);
                let (why, again) = conflict_round_why(&error, model_failed);
                let help = if again {
                    let boss = if crate::profile::name_ok(boss) {
                        boss
                    } else {
                        "<boss>"
                    };
                    format!(
                        "Another round can help: `proofkin pr retry {} --profile {boss}`, or \
                         **Try another round** on the step's card.",
                        opened.number
                    )
                } else {
                    "Another round would give up the same way: resolve it by hand, then \
                     **Try again**."
                        .to_owned()
                };
                let note = format!("{note}. {why} {help}");
                let mut comment = note.clone();
                let fix_failures = !merge_failures.is_empty();
                for (index, failure) in merge_failures.iter().enumerate() {
                    comment += &format!("\n\nAttempt {}: {failure}.", index + 1);
                }
                let label = if fix_failures {
                    "Fix attempt"
                } else {
                    "Attempt"
                };
                for (index, failure) in failures.into_iter().enumerate() {
                    comment += &format!(
                        "

{label} {}: {failure}.",
                        index + 1
                    );
                }
                if error.is::<MachineStop>() {
                    comment += &format!(
                        "

All three machine tries stopped. The last stopped because {}.",
                        crate::runs::one_line(&format!("{error:#}")),
                    );
                }
                (None, comment, note)
            }
        };
        retry.needs_person = head.is_none();
        let report = crate::redact::redact(&report).0;
        let mut basis = pull_work_basis(original, &conflict.head_commit, head.as_deref(), merger);
        if head.is_none() {
            let boss = if crate::profile::name_ok(boss) {
                boss
            } else {
                "<boss>"
            };
            basis += &format!(
                "

Try again: `proofkin pr retry {} --profile {boss}`",
                opened.number
            );
        }
        let comment = crate::redact::redact(&format!("{note}\n\n{basis}")).0;
        let posted = match pulls.comment(&share.name, &conflict.id, &comment).await {
            Ok(()) => report,
            Err(error) => {
                let why = crate::redact::redact(&format!("{error:#}")).0;
                format!("{report}; couldn't comment on GitHub: {why}")
            }
        };
        // The round's report goes with the step's wait: for the merge's checks, or a person.
        let (wait, kind) = match &head {
            Some(commit) => (
                pushed_wait(commit, &format!("Merge {base} into {branch}")),
                Waiting::Github,
            ),
            None => (
                posted.lines().next().unwrap_or_default().to_owned(),
                Waiting::Person,
            ),
        };
        let round = crate::retro::PullRound::conflict(head.is_some());
        self.pull_round_ended(id, task_id, opened, &wait, kind, &posted, round);
        head
    }

    /// Runs a pull request round's checks on a merge of the base without conflicts, which the
    /// boss's merge queue asked for: what CI tests next must still build. Returns the failed
    /// checks for a fix commit, as a resolution whose checks failed does.
    #[allow(clippy::too_many_arguments)]
    async fn check_clean_merge(
        &self,
        id: &EndpointId,
        task_id: u64,
        access: Access,
        share: &Share,
        wt: &Worktree,
        signed: &Evidence,
        retry: &mut RetryRound,
        timeout: Duration,
    ) -> Result<Option<UnverifiedMerge>> {
        let names: Vec<String> = pull_round_checks(signed, share, access, None, &[])
            .0
            .into_iter()
            .filter(|name| name != crate::spec::DEPS && name != crate::spec::CHANGED)
            .collect();
        let mut checks = Vec::new();
        for name in &names {
            if crate::spec::is_built_in(name) {
                checks.push((name, None));
            } else if access >= Access::Full
                && let Some(command) = share.checks.get(name)
            {
                checks.push((name, Some(command)));
            }
        }
        if checks.is_empty() {
            return Ok(None);
        }
        let ctx = TaskContext::new(access, &wt.path);
        let (results, notes) = self
            .run_task_checks(
                id,
                task_id,
                &ctx.workspace,
                &checks,
                (1, 1),
                timeout,
                None,
                None,
            )
            .await;
        if let Some(why) = results.iter().find_map(CheckResult::stop_reason) {
            return Err(MachineStop(why).into());
        }
        if !results.iter().any(|result| result.blocks(false)) {
            return Ok(None);
        }
        retry
            .failures
            .push(with_task_notes(failed_checks(&results, false), &notes));
        Ok(Some(UnverifiedMerge {
            checks: results,
            outside: Vec::new(),
        }))
    }

    /// Runs the folder's pull request checks on head `tip` merged with its `base` branch, in
    /// a repository without CI whose folder lets `boss` merge on them (#1153), and attaches
    /// their signed record to the pull request: the record, once they all passed; else why
    /// they didn't.
    #[allow(clippy::too_many_arguments)]
    async fn check_without_ci(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        tip: &PullHead,
        base: Option<&str>,
        signed: &Evidence,
        boss: &str,
        leftovers: &workspace::Leftovers,
    ) -> Result<Evidence> {
        let base = base.context("GitHub didn't report the pull request's base branch")?;
        let _slot = self.take_slot(id, task_id, Some(&share.name)).await;
        let (access, active) = self.pull_update_access(id, share)?;
        let names = pull_round_checks(signed, &active, access, None, &[]).0;
        let mut checks = Vec::new();
        // A merge's changes are its base's, so the merged head runs no `changed` check.
        let runs_here = |name: &&String| {
            name.as_str() != crate::spec::DEPS && name.as_str() != crate::spec::CHANGED
        };
        for name in names.iter().filter(runs_here) {
            if crate::spec::is_built_in(name) {
                checks.push((name, None));
            } else if access >= Access::Full
                && let Some(command) = active.checks.get(name)
            {
                checks.push((name, Some(command)));
            }
        }
        if checks.is_empty() {
            bail!("the folder has no pull request checks this agent may run");
        }
        let (repo, creds) = pulls.merge_repository(&share.name).await?;
        if repo.path.canonicalize()? != share.path.canonicalize()? {
            bail!("the linked clone isn't the shared folder");
        }
        let mut wt = Worktree::for_pull_request(
            &repo.path,
            &self.worktrees_dir.join(&share.name),
            &tip.branch,
            &tip.commit,
        )
        .await?;
        let _workspace = self.workspaces.worktree(&wt.path, leftovers);
        let (merged, fetched) =
            Self::merge_pull_base_at(&repo, &creds, &mut wt, Some(base)).await?;
        let fetched = fetched.context("the base branch wasn't fetched")?;
        if merged.is_none() && !wt.contains(&fetched).await? {
            bail!("it conflicts with {base}");
        }
        let ctx = TaskContext::new(access, &wt.path);
        let timeout = pulls.maintenance_check_timeout();
        let (mut results, _) = self
            .run_task_checks(
                id,
                task_id,
                &ctx.workspace,
                &checks,
                (1, 1),
                timeout,
                None,
                None,
            )
            .await;
        if let Some(why) = results.iter().find_map(CheckResult::stop_reason) {
            bail!("{why}");
        }
        let failed: Vec<String> = results
            .iter()
            .filter(|result| !result.passed)
            .map(|result| result.line(false))
            .collect();
        if !failed.is_empty() {
            bail!("{}", failed.join(", "));
        }
        // Their output stays here: the record goes to GitHub.
        for result in &mut results {
            result.output.clear();
        }
        let mut record = Evidence::new(
            EvidenceKind::Task,
            &self.name,
            self.endpoint.id(),
            *id,
            task_id,
        );
        record.share = Some(share.name.clone());
        record.attempts = 1;
        record.checks = results;
        record.git = Some(GitCommit {
            branch: tip.branch.clone(),
            base: fetched,
            commit: Some(tip.commit.clone()),
            files: Vec::new(),
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        let text = format!(
            "This repository has no CI, and its folder lets {boss}, the Proofkin boss, merge \
             it on {}.",
            crate::pulls::checks_without_ci(&record, &self.name)
        );
        let record = record.sign(&text, self.endpoint.secret_key());
        let json = serde_json::to_string_pretty(&record)?;
        let body = format!(
            "{text}\n\n<details><summary>Their signed record</summary>\n\n```json\n{json}\n```\n\n\
             </details>\n\n{}{} -->",
            crate::pulls::WITHOUT_CI_MARKER,
            tip.commit
        );
        pulls
            .comment(&share.name, &tip.id, &body)
            .await
            .context("attaching the checks' signed record to the pull request")?;
        Ok(record)
    }

    fn pull_update_access(&self, id: &EndpointId, share: &Share) -> Result<(Access, Share)> {
        let trust = self.trust.lock().unwrap();
        let granted = trust
            .get(id)
            .filter(|peer| peer.can_delegate && peer.shares.contains(&share.name))
            .context("the requester no longer has access to the folder")?;
        let active = self
            .shares
            .lock()
            .unwrap()
            .get(&share.name)
            .cloned()
            .filter(|s| s.path == share.path && s.worktrees && s.pull_requests)
            .context("the folder no longer takes pull request steps")?;
        let access = effective_access(granted.access, active.max_access);
        if access < Access::WorkspaceWrite {
            bail!("the requester no longer has edit access to the folder");
        }
        Ok((access, active))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_pull_task(
        &self,
        id: &EndpointId,
        task_id: u64,
        access: Access,
        share: &Share,
        wt: &Worktree,
        work: PullTask<'_>,
        round: &str,
        signed: &Evidence,
        retry: &mut RetryRound,
        check_timeout: Duration,
    ) -> Result<VerifiedPullTask> {
        let executor = self
            .executor
            .as_deref()
            .context("this agent serves no model provider")?;
        let providers = executor.providers();
        let provider = signed
            .provider
            .filter(|p| providers.contains(p))
            .or_else(|| providers.first().copied())
            .context("this agent serves no model provider")?;
        let workspace = crate::llm::policy::Workspace::new(&wt.path)?;
        if let PullTask::Conflicts(merge) = work {
            for path in &merge.conflicts {
                if let Some(reason) = workspace.check_write(path) {
                    bail!("the model cannot change {path}: {reason}");
                }
            }
        }
        let failed = match work {
            PullTask::Ci(check, ..) => Some(check.name.as_str()),
            _ => None,
        };
        // A CI fix leaves to CI the checks it runs whole, and those it ran faster than this
        // worker does.
        let (ci, faster) = match work {
            PullTask::Ci(check, ..) if access >= Access::Full => {
                round_ci_checks(share, check, worker_check_millis)
            }
            _ => (share.ci_checks.clone(), None),
        };
        let (names, left_to_ci) = pull_round_checks(signed, share, access, failed, &ci);
        // A merge round pushes once the folder's lint checks accept the merge (#1319).
        let merging = matches!(work, PullTask::Conflicts(_) | PullTask::Fix(..));
        let (names, left_to_ci) = if merging {
            let (run, mut left) = merge_round_checks(names, share);
            left.extend(left_to_ci);
            (run, left)
        } else {
            (names, left_to_ci)
        };
        let merge_note = merge_round_note(&names, &left_to_ci).filter(|_| merging);
        let ci_verifies = match work {
            PullTask::Ci(..) => ci_verifies_note(&left_to_ci, faster.as_deref()),
            PullTask::Conflicts(_) | PullTask::Fix(..) => merge_verifies_note(&left_to_ci),
            PullTask::Reviews(_) => None,
        };
        // The folder's check named like the failed CI check, which the round runs whole.
        let broad = failed
            .and_then(|name| folder_check_for(share, name))
            .filter(|name| names.iter().any(|n| n == name));
        // A CI fix runs the tests CI's log names first, before any check that runs them too.
        let failing_command = match work {
            PullTask::Ci(_, log, ..) if access >= Access::Full => {
                failing_tests_check(log, share, !left_to_ci.is_empty() || broad.is_some())
            }
            _ => None,
        };
        let failing_name = FAILING_TESTS.to_owned();
        let mut checks = names
            .iter()
            .map(|name| {
                if name == crate::spec::DEPS && access < Access::Full {
                    bail!("check {name} needs full access");
                } else if crate::spec::is_built_in(name) {
                    Ok((name, None))
                } else if access < Access::Full {
                    bail!("check {name} needs full access");
                } else {
                    let command = share
                        .checks
                        .get(name)
                        .with_context(|| format!("check {name} is no longer available"))?;
                    Ok((name, Some(command)))
                }
            })
            .collect::<Result<Vec<_>>>()?;
        if let Some(command) = &failing_command {
            checks.insert(0, (&failing_name, Some(command)));
        }
        // The round doesn't check whether the tests CI names fail without its fix when they
        // plainly fail because of the pull request's change.
        let caused = match work {
            PullTask::Ci(_, _, Some(why), _) => {
                let mut names = vec![failing_name.clone()];
                names.extend(broad.map(str::to_owned));
                Some((names, why.to_owned()))
            }
            _ => None,
        };
        let ctx = TaskContext::new(access, &wt.path);
        // Tests added late must be named in a claim too, or the pull request's claims gate fails.
        let claims_offered = ctx.mcp.contains_key(crate::checks_mcp::SERVER)
            && checks.iter().any(|(name, command)| {
                name.as_str() == crate::pulls::CLAIMS_CHECK && command.is_some()
            });
        let guidance = crate::pulls::check_guidance(
            crate::pulls::has_claims_gate(&wt.path, &share.checks),
            claims_offered,
        );
        let failed_check;
        let (asked, action, label) = match work {
            PullTask::Conflicts(merge) => {
                let named = crate::boundary::wrap("git merge", &conflicts_named(&merge.conflicts));
                let mut ask = String::from(
                    "Resolve each of these conflicts, keeping both sides' intent. Change nothing \
                     else. If the merge breaks files without conflicts, leave them: a separate \
                     fix commit after the merge can change those. Do not commit or push.",
                );
                if let Some(note) = &merge_note {
                    ask += &format!(" {note}");
                }
                let prompt = crate::evidence::merge_prompt(&ask, &named);
                (
                    prompt,
                    "resolving pull request conflicts",
                    "merge resolution",
                )
            }
            PullTask::Fix(base, merge) => {
                let mut prompt = crate::pulls::maintenance::merge_fix_prompt(
                    base,
                    &merge.checks,
                    &merge.outside,
                    &guidance,
                );
                if let Some(note) = &merge_note {
                    prompt = format!("{}\n\n{note}", prompt.trim_end());
                }
                (prompt, "fixing what the merge broke", "merge fix")
            }
            PullTask::Ci(check, log, ..) => {
                failed_check = format!("fixing failed check `{}`", check.name);
                (
                    check.prompt(log, &guidance),
                    failed_check.as_str(),
                    "CI fix",
                )
            }
            PullTask::Reviews(threads) => (
                reviews::prompt(threads, &guidance),
                "addressing pull request review comments",
                "review changes",
            ),
        };
        let attempts = 2;
        let mut task = LlmTask::new(provider, asked.clone())
            .in_share(&share.name)
            .with_checks(
                checks.iter().map(|(name, _)| (*name).clone()).collect(),
                Some(attempts),
            );
        let deps = checks
            .iter()
            .position(|(name, _)| name.as_str() == crate::spec::DEPS)
            .map(|i| checks.remove(i));
        let choice = crate::models::choice(&self.models.lock().unwrap(), provider);
        task.model = choice.pick(None)?;
        task.effort = choice.pick_effort(None)?;
        let pinned = if let Some(deployed) = &self.deployed {
            deployed
                .admit(&task, false)
                .map_err(|(_, message)| anyhow!("{message}"))?;
            Some(deployed.current().map_err(|why| anyhow!("{why}"))?)
        } else {
            None
        };
        // A CI fix starts from a failing head, so the baseline only helps explain the failure.
        let defer_to_ci = matches!(work, PullTask::Reviews(_));
        let first = (1 + u32::try_from(retry.failures.len()).unwrap_or(attempts)).min(attempts);
        if let Some(failure) = retry.failures.last() {
            task.prompt = crate::evidence::resume_prompt(&asked, failure, None, &[], &[]);
        }
        let work = async {
            for used in first..=attempts {
                let progress = Progress {
                    attempt: Some(used),
                    attempts: Some(attempts),
                    ..Progress::new(
                        Phase::Running,
                        format!("{round} · attempt {used} of {attempts}: the model is {action}"),
                    )
                };
                self.send_progress(id, task_id, progress.clone());
                let activity = (provider == Provider::Copilot).then(ActivityReporter::default);
                let ran = if let Some(activity) = &activity {
                    activity
                        .during(
                            executor.execute_with_activity(&task, &ctx, Some(activity)),
                            |activity| {
                                self.send_progress(
                                    id,
                                    task_id,
                                    Progress {
                                        activity: Some(activity),
                                        ..progress.clone()
                                    },
                                );
                            },
                        )
                        .await
                } else {
                    executor.execute(&task, &ctx).await
                };
                let ran = match ran {
                    Ok(ran) => ran,
                    Err(error)
                        if error.is::<crate::llm::ModelTimeout>()
                            || error.is::<tokio::time::error::Elapsed>() =>
                    {
                        return Err(MachineStop(format!("the model timed out: {error:#}")).into());
                    }
                    Err(error) if used < attempts => {
                        retry.failures.push(MODEL_UNFINISHED.to_owned());
                        let changes = if activity.is_some() {
                            match wt.diff_stat().await {
                                Ok(stat) => Some(stat),
                                Err(error) => {
                                    eprintln!(
                                        "{}: could not summarize the worktree for task {task_id}: {error:#}",
                                        self.name
                                    );
                                    None
                                }
                            }
                        } else {
                            None
                        };
                        let (checks, notes) = activity
                            .as_ref()
                            .map_or_else(Default::default, ActivityReporter::handoff);
                        task.prompt = crate::evidence::resume_prompt(
                            &asked,
                            &format!("{error:#}"),
                            changes.as_deref(),
                            &checks,
                            &notes,
                        );
                        continue;
                    }
                    Err(error) => {
                        retry.failures.push(MODEL_UNFINISHED.to_owned());
                        return Err(error);
                    }
                };
                let ai = authorship::ai_trailers(provider, ran.model.as_deref());
                let staged = work.stage(wt, &workspace).await?;
                let changed = staged.changed;
                if !staged.markers.is_empty() {
                    let named = markers_named(&staged.markers);
                    let why = format!("conflict markers are left in {named}");
                    retry.failures.push(why.clone());
                    if used == attempts {
                        bail!("{why}");
                    }
                    task.prompt = crate::evidence::markers_prompt(&asked, &named, false);
                    continue;
                }
                // The merge commit holds only the conflicts' resolution. Other changes wait
                // for a fix commit after it, which only checks can call for.
                if !staged.outside.is_empty() {
                    let named = conflicts_named(&staged.outside);
                    let why = format!(
                        "the merge resolution changed files other than the conflicts: {named}"
                    );
                    if checks.is_empty() {
                        retry.failures.push(why);
                        return Err(OutsideConflicts {
                            resolution: true,
                            files: staged.outside,
                        }
                        .into());
                    }
                    retry.failures.push(why);
                    return Ok(VerifiedPullTask {
                        tree: wt.resolution_tree().await?,
                        details: String::new(),
                        ci_reason: None,
                        answers: Vec::new(),
                        unverified: Some(UnverifiedMerge {
                            checks: Vec::new(),
                            outside: staged.outside,
                        }),
                        ai,
                    });
                }
                let answers = match work.answers(&ran.output, changed) {
                    Ok(answers) => answers,
                    Err(error) if used < attempts => {
                        retry.failures.push(format!("{error:#}"));
                        task.prompt = crate::evidence::resume_prompt(
                            &asked,
                            &format!("{error:#}"),
                            None,
                            &[],
                            &[],
                        );
                        continue;
                    }
                    Err(error) => {
                        retry.failures.push(format!("{error:#}"));
                        return Err(error);
                    }
                };
                let mut tree = wt.resolution_tree().await?;
                let mut results = Vec::new();
                if let Some(deps) = &deps {
                    // The lockfile update is part of the tree to verify. Other checks
                    // must still leave that tree unchanged.
                    (results, _) = self
                        .run_task_checks(
                            id,
                            task_id,
                            &ctx.workspace,
                            std::slice::from_ref(deps),
                            (used, attempts),
                            check_timeout,
                            None,
                            None,
                        )
                        .await;
                    if results[0].passed {
                        let staged = work.stage(wt, &workspace).await?;
                        let updated = wt.resolution_tree().await?;
                        if !staged.markers.is_empty()
                            || !staged.outside.is_empty()
                            || wt.changed_outside_cargo_lock(&tree, &updated).await?
                        {
                            bail!("the deps check made changes other than updating Cargo.lock");
                        }
                        tree = updated;
                    }
                }
                if let Some(why) = results.iter().find_map(CheckResult::stop_reason) {
                    return Err(MachineStop(why).into());
                }
                let is_ci = matches!(work, PullTask::Ci(..));
                let compares = is_ci || matches!(work, PullTask::Reviews(_));
                let start = Some((wt.base.as_str(), Path::new("")));
                // The tests CI's log names run first: while they fail, the folder's check
                // named like the failed CI check, which runs them too, doesn't run.
                let failing_first = usize::from(
                    checks
                        .first()
                        .is_some_and(|(name, _)| name.as_str() == FAILING_TESTS),
                );
                let (first, rest) = checks.split_at(failing_first);
                let (checked, mut notes) = self
                    .run_task_checks(
                        id,
                        task_id,
                        &ctx.workspace,
                        first,
                        (used, attempts),
                        check_timeout,
                        None,
                        compares.then(|| CheckBaseline {
                            share,
                            start,
                            defer_to_ci,
                            comparisons: &mut retry.check_comparisons,
                            caused: caused.clone(),
                            limit_from_history: is_ci,
                        }),
                    )
                    .await;
                let failing_failed = checked.iter().any(|r| r.blocks(defer_to_ci));
                let stopped = checked
                    .iter()
                    .any(|r| r.blocks(defer_to_ci) && r.stop_reason().is_some());
                results.extend(checked);
                let rest: Vec<_> = rest
                    .iter()
                    .filter(|(name, _)| !(failing_failed && Some(name.as_str()) == broad))
                    .copied()
                    .collect();
                if !stopped {
                    let (checked, more) = self
                        .run_task_checks(
                            id,
                            task_id,
                            &ctx.workspace,
                            &rest,
                            (used, attempts),
                            check_timeout,
                            None,
                            compares.then(|| CheckBaseline {
                                share,
                                start,
                                defer_to_ci,
                                comparisons: &mut retry.check_comparisons,
                                caused: caused.clone(),
                                limit_from_history: is_ci,
                            }),
                        )
                        .await;
                    results.extend(checked);
                    notes.extend(more);
                }
                if let Some(why) = results
                    .iter()
                    .filter(|r| r.blocks(defer_to_ci))
                    .find_map(CheckResult::stop_reason)
                {
                    return Err(MachineStop(why).into());
                }
                // A CI fix is judged by CI's failing tests: a check that fails here only in
                // tests CI's own run passed is left to CI, as a warning (issue #1301).
                let waived = match work {
                    PullTask::Ci(_, log, _, head) => passed_in_ci(wt, head, log, &results).await,
                    _ => Vec::new(),
                };
                let blocks = |r: &CheckResult| {
                    r.blocks(defer_to_ci) && !waived.iter().any(|(name, _)| *name == r.name)
                };
                if results.iter().any(blocks) {
                    let why = with_task_notes(failed_checks(&results, defer_to_ci), &notes);
                    retry.failures.push(why.clone());
                    // Retrying the resolution can't fix a file outside the conflicts that the
                    // merge broke; a fix commit after the merge, which may change any file, can.
                    if matches!(work, PullTask::Conflicts(_)) {
                        if !work.stage(wt, &workspace).await?.outside.is_empty()
                            || wt.resolution_tree().await? != tree
                        {
                            bail!("the checks changed the {label}");
                        }
                        return Ok(VerifiedPullTask {
                            tree,
                            details: String::new(),
                            ci_reason: None,
                            answers: Vec::new(),
                            unverified: Some(UnverifiedMerge {
                                checks: results,
                                outside: Vec::new(),
                            }),
                            ai,
                        });
                    }
                    if used == attempts {
                        bail!("{why}");
                    }
                    task.prompt = retry_prompt_with_ci(&asked, &results, defer_to_ci);
                    continue;
                }
                let staged = work.stage(wt, &workspace).await?;
                if !staged.markers.is_empty()
                    || !staged.outside.is_empty()
                    || wt.resolution_tree().await? != tree
                {
                    bail!("the checks changed the {label}");
                }
                let model = ran.model.map_or_else(
                    || format!("{provider} (model not reported)"),
                    |model| format!("{} ({provider})", conflicts_named(&[model])),
                );
                let mut details = format!("Model: {model}.");
                let ran_checks: Vec<_> = results.iter().map(|r| r.name.clone()).collect();
                let passed: Vec<_> = results
                    .iter()
                    .filter(|r| r.passed)
                    .map(|r| r.name.clone())
                    .collect();
                if task.checks.is_empty() {
                    details += " No checks were requested.";
                } else if passed.len() == ran_checks.len() {
                    details += &format!(" Checks passed: {}.", conflicts_named(&passed));
                } else {
                    let passed = if passed.is_empty() {
                        "none".to_owned()
                    } else {
                        conflicts_named(&passed)
                    };
                    details += &format!(
                        " Checks run: {}; passed: {passed}.",
                        conflicts_named(&ran_checks)
                    );
                }
                if let Some(note) = &ci_verifies {
                    details += &format!(" {note}");
                }
                for (check, tests) in &waived {
                    details += &format!(" {}", passed_in_ci_warning(check, tests));
                }
                let ci_reason = match work {
                    PullTask::Ci(..) | PullTask::Fix(..) => FailedCheck::fix_reason(&ran.output),
                    _ => None,
                };
                return Ok(VerifiedPullTask {
                    tree,
                    details: with_task_notes(details, &notes),
                    ci_reason,
                    answers,
                    unverified: None,
                    ai,
                });
            }
            unreachable!("both attempts return or retry")
        };
        if let Some(limit) = pinned.and_then(|p| p.budgets.timeout_secs) {
            tokio::time::timeout(Duration::from_secs(limit), work)
                .await
                .map_err(|_| {
                    MachineStop(format!(
                        "the model's {label} task reached the agent's time limit"
                    ))
                })?
        } else {
            work.await
        }
    }

    /// Runs team step `task` from `from`: its folder's team plan, or one this agent's
    /// model writes for it (see [`Inner::write_team_plan`]), on this agent's own peers
    /// (never one the work came down from), reporting each of its steps upward.
    /// The signed evidence holds the team run with every step's own signed evidence,
    /// so the requester (and anyone later) can check the whole tree.
    #[allow(clippy::too_many_arguments)]
    async fn lead_team(
        self: &Arc<Self>,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: &LlmTask,
        request: &crate::team::TeamRequest,
        origin: Option<&Origin>,
        run: &mut TaskRun,
    ) -> Result<Served> {
        let runner = self
            .team
            .clone()
            .ok_or_else(|| anyhow!("{} doesn't run team plans", self.name))?;
        let (ctx, share) = self.admit_task(id, task, run)?;
        // The folder's own team plan, else one its model writes, with this agent's first
        // provider.
        let writer = if share.team.is_some() {
            None
        } else if share.team_model {
            let provider = self
                .executor
                .as_ref()
                .and_then(|e| e.providers().first().copied());
            let writer = self.executor.clone().zip(provider).ok_or_else(|| {
                anyhow!(
                    "{} runs no models, so it can't write a team plan for '{}'",
                    self.name,
                    share.name
                )
            })?;
            Some(writer)
        } else {
            bail!(
                "folder '{}' on {} has no team plan for team steps",
                share.name,
                self.name
            );
        };
        if ctx.access < Access::WorkspaceWrite {
            bail!(
                "a team step needs edit access in '{}' on {}; {from} has {}",
                share.name,
                self.name,
                ctx.access
            );
        }
        if request
            .chain
            .iter()
            .any(|c| *c == self.endpoint.id().to_string())
        {
            bail!(
                "this work came down through {} already; taking it again would loop",
                self.name
            );
        }
        run.granted = Some(ctx.access);
        let _workspace = writer
            .as_ref()
            .map(|_| self.workspaces.folder(&share.path, &run.leftovers));
        let _awake = self.peer_task_in_progress();
        let _ = self.events.send(Event::TaskReceived {
            from: from.to_owned(),
            task_id,
            provider: task.provider,
            origin: origin.cloned(),
            team: true,
        });
        let agent = Agent {
            inner: self.clone(),
        };
        let observe = |update: crate::team::TeamUpdate<'_>| {
            let event = match update.step {
                None => Event::TeamRun {
                    from: from.to_owned(),
                    task_id,
                    run: update.run.to_owned(),
                    steps: update.plan.steps.clone(),
                },
                Some((step, state)) => Event::TeamStep {
                    from: from.to_owned(),
                    task_id,
                    step: step.to_owned(),
                    state: Box::new(state.clone()),
                    review: update.review.cloned(),
                },
            };
            let _ = self.events.send(event);
            self.send_progress(id, task_id, crate::team::progress(&update));
        };
        let work = async {
            let (template, notes) = match &writer {
                Some((executor, provider)) => {
                    self.write_team_plan(
                        executor.as_ref(),
                        *provider,
                        &runner,
                        id,
                        from,
                        task_id,
                        task,
                        request,
                        &share,
                    )
                    .await?
                }
                None => (share.team.clone().unwrap_or_default(), Vec::new()),
            };
            let mut outcome = {
                let _waiting = self.wait_outside(id, task_id, WaitKind::Team);
                runner
                    .run(&agent, &template, task, request, *id, observe)
                    .await?
            };
            for note in notes {
                outcome.output = format!("{}\n\n{note}", outcome.output.trim_end());
            }
            anyhow::Ok(outcome)
        };
        let outcome = work.await?;
        // What its team's results hold goes back only to a requester who may have it.
        if !outcome.labels.is_empty() && !self.may_have(id, &outcome.labels) {
            let recipients = runner.recipients(&agent);
            let granted = recipients
                .trust
                .get(id)
                .and_then(|p| p.m365.as_ref())
                .map(|g| g.labels.clone())
                .unwrap_or_default();
            bail!(
                "the team's results hold Microsoft 365 content (labels: {}) that {from} may not \
                 receive; they stay with {} (team run {}). Grant it with: {}",
                outcome.labels.join(", "),
                self.name,
                outcome.record.id,
                recipients.grant_command(
                    id,
                    from,
                    &crate::knowledge::union_labels(&granted, &outcome.labels)
                )
            );
        }
        let output = crate::redact::redact_with_note(&outcome.output, &self.name);
        let mut evidence = Evidence::new(
            EvidenceKind::Task,
            &self.name,
            self.endpoint.id(),
            *id,
            task_id,
        );
        evidence.share = Some(share.name.clone());
        evidence.prompt_sha256 = sha256_hex(task.prompt.as_bytes());
        // Checked when the team step was admitted.
        evidence.context =
            crate::evidence::context_uses(&task.prompt, &task.context).unwrap_or_default();
        evidence
            .context
            .extend(crate::evidence::marked_use(&task.prompt, &task.m365).unwrap_or_default());
        // What its team's results hold, so the requester marks what it does with them.
        if !outcome.labels.is_empty() {
            evidence.context.push(crate::evidence::ContextUse {
                source: "team".to_owned(),
                sha256: sha256_hex(output.as_bytes()),
                results: outcome.marked,
                labels: outcome.labels.clone(),
            });
        }
        evidence.git = outcome.git;
        evidence.team = Some(Box::new(outcome.record));
        Ok(Served {
            evidence: evidence.sign(&output, self.endpoint.secret_key()),
            output,
            patch: outcome.patch,
            ok: outcome.ok,
            stopped: None,
            model: None,
            fallback: None,
            usage: None,
        })
    }

    /// Has `executor`'s model write the team plan for team step `task` from `from` in
    /// folder `share`, whose owner leaves team plans to it: with `provider` and the
    /// owner's default model and reasoning effort for it, read-only in the folder, in one
    /// of this agent's task slots while it writes. A plan that doesn't check out as
    /// [`crate::team::TeamRunner::run`] checks one goes back to it with what is wrong, up
    /// to [`crate::team::PLAN_TRIES`] tries in all; then this agent's own user approves
    /// it first if the owner asked for that or it runs on another person's peer (see
    /// [`crate::plan::Recipients::others_peers`]), and may ask for changes instead, up to
    /// [`crate::team::PLAN_CHANGE_ROUNDS`] times: the model writes it again with their
    /// note (with as many tries), and they are asked again. Returns the plan to run,
    /// which says first (in a comment) who wrote it, and what the lead's answer adds: who
    /// wrote it, and a note if the folder couldn't be brought up to date first.
    #[allow(clippy::too_many_arguments)]
    async fn write_team_plan(
        self: &Arc<Self>,
        executor: &dyn Executor,
        provider: Provider,
        runner: &crate::team::TeamRunner,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: &LlmTask,
        request: &crate::team::TeamRequest,
        share: &Share,
    ) -> Result<(String, Vec<String>)> {
        let agent = Agent {
            inner: self.clone(),
        };
        // A linked repository's clone first gets the repository's latest commit.
        let kept = self.update_folder(id, task_id, share, false).await;
        let prompt = runner.prompt(&agent, task, request, *id);
        let mut ask = LlmTask::new(provider, prompt.clone());
        let choice = crate::models::choice(&self.models.lock().unwrap(), provider);
        ask.model = choice.pick(None)?;
        ask.effort = choice.pick_effort(None)?;
        let ctx = TaskContext::new(Access::ReadOnly, &share.path);
        // What the model is asked: the prompt, with the changes its owner last asked for
        // (`asked`, in round `rounds` of changes).
        let (mut base, mut asked, mut rounds) = (prompt.clone(), None::<String>, 0);
        let (plan, model, approved) = loop {
            ask.prompt = base.clone();
            let mut tries = 0;
            let (plan, model, filled) = loop {
                tries += 1;
                let text = match (tries, &asked) {
                    (1, None) => format!("{}'s model is writing the team plan", self.name),
                    (1, Some(_)) => format!(
                        "{0}'s model is writing the team plan again, with the changes {0} \
                         asked for",
                        self.name
                    ),
                    _ => format!(
                        "{}'s model is writing the team plan again, told what was wrong with it",
                        self.name
                    ),
                };
                self.send_progress(id, task_id, Progress::new(Phase::Running, text));
                let ran = {
                    let _slot = self.take_slot(id, task_id, None).await;
                    executor.execute(&ask, &ctx).await.with_context(|| {
                        format!("{}'s model couldn't write the team plan", self.name)
                    })?
                };
                let plan = crate::team::written_plan(&ran.output);
                match runner.check(&agent, &plan, task, request) {
                    Ok(filled) => break (plan, ran.model.or_else(|| ask.model.clone()), filled),
                    Err(e) if tries < crate::team::PLAN_TRIES => {
                        let problems = format!("{e:#}");
                        ask.prompt = crate::team::plan_again_prompt(&base, &plan, &problems);
                    }
                    Err(e) => bail!(
                        "{}'s model couldn't write a team plan that checks out: {e:#}",
                        self.name
                    ),
                }
            };
            // A plan its model writes that runs on another person's peer waits for this
            // agent's user even in a folder that leaves team plans to it (#1213); so does
            // one it wrote again with the changes they asked for.
            let others = runner.others_peers(&agent, &filled);
            if !share.team_approval && others.is_empty() && asked.is_none() {
                break (plan, model, None);
            }
            self.send_progress(
                id,
                task_id,
                Progress::new(
                    Phase::Team,
                    format!("waiting for {} to approve the team plan", self.name),
                ),
            );
            let changes = rounds < crate::team::PLAN_CHANGE_ROUNDS;
            let mut text = crate::team::approval_text(
                from,
                &share.name,
                request,
                &plan,
                asked.as_deref().map(|note| (rounds, note)),
            );
            if !others.is_empty() {
                let names: Vec<String> = others.iter().map(|name| format!("@{name}")).collect();
                text.push_str(&format!(
                    "\n\nIt runs on another person's peer ({}): a team plan your model writes \
                     for other people's peers waits for you, even in a folder that leaves \
                     team plans to it.",
                    names.join(", ")
                ));
            }
            let answer = {
                let _waiting = self.wait_outside(id, task_id, WaitKind::Owner);
                self.ask_own_user(ApprovalAsk {
                    title: format!("Run this team plan for {from}?"),
                    text,
                    changes,
                    ..ApprovalAsk::default()
                })
                .await?
            };
            if answer.ok {
                break (plan, model, Some(rounds));
            }
            let note = answer
                .output
                .split_once(": ")
                .map(|(_, note)| note.trim().to_owned())
                .unwrap_or_default();
            if changes && answer.output.starts_with(CHANGES_ASKED) {
                rounds += 1;
                base = crate::team::plan_changes_prompt(&prompt, &plan, &self.name, &note);
                asked = Some(note);
                continue;
            }
            bail!(
                "{} didn't approve the team plan{}",
                self.name,
                if note.is_empty() {
                    String::new()
                } else {
                    format!(": {note}")
                }
            );
        };
        let by = crate::team::written_by(&self.name, provider, model.as_deref(), from, approved);
        let notes = std::iter::once(format!("{by}.")).chain(kept).collect();
        Ok((format!("// {by}\n{plan}"), notes))
    }

    fn wait_outside(&self, peer: &EndpointId, task_id: u64, kind: WaitKind) -> OutsideWait<'_> {
        let waiting = OutsideWait {
            inner: self,
            id: (*peer, task_id),
        };
        waiting.set(kind);
        waiting
    }

    /// Waits for an agent slot and, for editing work, room in its folder.
    async fn take_slot(&self, peer: &EndpointId, task_id: u64, folder: Option<&str>) -> Place<'_> {
        let (place, wait) = self
            .queue_task(peer, task_id, folder, false)
            .expect("unbounded");
        wait.await
            .expect("a queued task stays until scheduled or cancelled");
        place
    }

    /// Queues a task for an agent slot and, for editing work, room in its folder; the
    /// receiver fires when it has them. With `bounded`, refuses a task that would wait past
    /// a full queue (`proofkin agent limits --queue`).
    fn queue_task(
        &self,
        peer: &EndpointId,
        task_id: u64,
        folder: Option<&str>,
        bounded: bool,
    ) -> Result<(Place<'_>, oneshot::Receiver<()>)> {
        let id = (*peer, task_id);
        let (ready, wait) = oneshot::channel();
        let mut full = None;
        self.update_slots(|slots| {
            slots.queue.push_back(WaitingTask {
                id,
                folder: folder.map(str::to_owned),
                ready,
            });
            if !bounded {
                return;
            }
            slots.fill(&self.shares.lock().unwrap(), self.machine.as_ref());
            let limit = slots.queue_limit();
            if slots.queue.len() > limit && slots.queue.iter().any(|task| task.id == id) {
                slots.queue.retain(|task| task.id != id);
                full = Some((slots.queue.len(), limit));
            }
        });
        if let Some((queued, limit)) = full {
            return Err(anyhow::Error::new(crate::audit::Refusal {
                by: "queue",
                message: queue_full_refusal(&self.name, queued, limit),
            }));
        }
        Ok((Place { inner: self, id }, wait))
    }

    fn update_slots(&self, change: impl FnOnce(&mut Slots)) {
        let mut slots = self.slots.lock().unwrap();
        change(&mut slots);
        if !slots.queue.is_empty() {
            let reports = {
                let shares = self.shares.lock().unwrap();
                slots.fill(&shares, self.machine.as_ref());
                slots.queue_reports(&shares, &self.name)
            };
            for ((peer, task_id), text) in reports {
                self.send_progress(&peer, task_id, Progress::new(Phase::Queued, text));
            }
        }
        slots.refresh_machine(self.machine.as_ref());
        self.announce_load(&slots);
    }

    fn announce_load(&self, slots: &Slots) {
        let ids: Vec<EndpointId> = self.peers.lock().unwrap().keys().copied().collect();
        let (withheld, granted) = {
            let trust = self.trust.lock().unwrap();
            let granted: HashMap<EndpointId, Vec<String>> = ids
                .iter()
                .filter_map(|id| Some((*id, self.folders_granted(&trust, id)?)))
                .collect();
            (trust.readings_withheld(), granted)
        };
        for (peer, handle) in self.peers.lock().unwrap().iter_mut() {
            let folders = granted.get(peer).map(Vec::as_slice);
            self.send_load(slots, peer, handle, withheld.contains(peer), folders);
        }
    }

    /// Sends this agent's load to the connected peer `peer` alone.
    fn announce_load_to(&self, slots: &Slots, peer: &EndpointId) {
        let (withheld, folders) = {
            let trust = self.trust.lock().unwrap();
            (
                !trust.shares_machine_readings(peer),
                self.folders_granted(&trust, peer),
            )
        };
        if let Some(handle) = self.peers.lock().unwrap().get_mut(peer) {
            self.send_load(slots, peer, handle, withheld, folders.as_deref());
        }
    }

    /// The folders `peer` may run tasks in, by name, whose tasks its load reports (#1286):
    /// none when it may not delegate or this agent serves no tasks.
    fn folders_granted(&self, trust: &TrustStore, peer: &EndpointId) -> Option<Vec<String>> {
        if !self.serve_checks {
            return None;
        }
        trust
            .get(peer)
            .filter(|p| p.can_delegate && !p.shares.is_empty())
            .map(|p| p.shares.clone())
    }

    /// Sends `peer` this agent's load with its machine's readings or, to a peer they're
    /// `withheld` from (#1214), its slots and whether there's room, only when those change.
    /// It tells the tasks in each of `folders`, the folders `peer` may use.
    fn send_load(
        &self,
        slots: &Slots,
        peer: &EndpointId,
        handle: &mut PeerHandle,
        withheld: bool,
        folders: Option<&[String]>,
    ) {
        let serves = self.executor.is_some();
        let paused = self.paused.load(Ordering::Relaxed);
        let with_folders = |mut load: Message| {
            if let (Message::Load { folders: told, .. }, Some(names)) = (&mut load, folders) {
                *told = Some(slots.folder_tasks(names, peer));
            }
            load
        };
        if !withheld {
            handle.sent_withheld_load = None;
            let _ = handle
                .tx
                .send(with_folders(slots.load_for(peer, serves, paused)));
            return;
        }
        let load = with_folders(slots.load_without_machine(peer, serves, paused));
        if handle.sent_withheld_load.as_ref() != Some(&load) {
            handle.sent_withheld_load = Some(load.clone());
            let _ = handle.tx.send(load);
        }
    }

    /// Samples the machine when `reporter` says it's time and, when it says to report, sends
    /// the samples to the connected peers that get this machine's readings (#1214): only an
    /// agent that serves reports its machine.
    fn report_telemetry(&self, reporter: &mut crate::telemetry::Reporter) {
        let Some(machine) = self.executor.as_ref().and(self.machine.as_ref()) else {
            return;
        };
        let withheld = self.trust.lock().unwrap().readings_withheld();
        if self
            .peers
            .lock()
            .unwrap()
            .keys()
            .all(|peer| withheld.contains(peer))
        {
            // No peer gets the readings: none are taken, and the first that does gets them
            // from its first tick.
            reporter.reset();
            return;
        }
        let load = self.slots.lock().unwrap().machine.clone();
        let sample = || machine.sample(load.as_ref());
        let now = tokio::time::Instant::now();
        let Some(samples) = reporter.tick(now, &machine.limits(), sample) else {
            return;
        };
        for (peer, handle) in self.peers.lock().unwrap().iter() {
            if withheld.contains(peer) {
                continue;
            }
            let _ = handle.tx.send(Message::Telemetry {
                machine: machine.id().to_owned(),
                samples: samples.clone(),
            });
        }
    }

    /// Makes this agent's tasks and checks wait by `limits` (`proofkin agent limits`).
    fn apply_limits(&self, limits: ResourceLimits) {
        if let Some(machine) = &self.machine {
            machine.set_limits(limits);
        }
        // Checks wait for resources only in the program (see hold_work_for_resources).
        if crate::resources::admission().is_some() {
            crate::resources::set_check_limits(limits);
        }
    }

    /// How far a controlling boss may set each limit, from the owner's own `limits` and
    /// `ranges`, the default floors from the machine's `resources`.
    fn limit_bounds(
        &self,
        owner: &ResourceLimits,
        ranges: &crate::protocol::LimitRanges,
        resources: Option<&crate::protocol::MachineResources>,
    ) -> crate::protocol::Bounds {
        match &self.machine {
            Some(machine) => machine.bounds(owner, ranges, resources),
            None => crate::protocol::Bounds::new(
                owner,
                ranges,
                resources,
                crate::check_slots::machine_tasks_env().and_then(|n| u32::try_from(n).ok()),
            ),
        }
    }

    async fn watch_machine(self: Arc<Self>) {
        let mut shutdown = self.shutdown.subscribe();
        let cleaning = Arc::new(AtomicBool::new(false));
        let mut cleaned: Option<tokio::time::Instant> = None;
        let mut reporter = crate::telemetry::Reporter::default();
        loop {
            tokio::select! {
                _ = shutdown.wait_for(|stopping| *stopping) => return,
                () = tokio::time::sleep(MACHINE_LOAD_INTERVAL) => {}
            }
            if cleaned.is_none_or(|at| at.elapsed() >= CACHE_CLEAN_INTERVAL)
                && !cleaning.swap(true, Ordering::AcqRel)
            {
                cleaned = Some(tokio::time::Instant::now());
                let (inner, cleaning) = (self.clone(), cleaning.clone());
                tokio::task::spawn_blocking(move || {
                    let notes = inner
                        .machine
                        .as_ref()
                        .map(Machine::clean_caches)
                        .unwrap_or_default();
                    for text in notes {
                        eprintln!("{text}");
                        let _ = inner.events.send(Event::MachineNotice { text });
                    }
                    cleaning.store(false, Ordering::Release);
                });
            }
            if self.peers.lock().unwrap().is_empty() {
                reporter.reset();
                continue;
            }
            self.report_telemetry(&mut reporter);
            let held = {
                let slots = self.slots.lock().unwrap();
                slots.hold_changed(self.machine.as_ref())
            };
            if held {
                // Start the tasks held for resources the machine has again, or tell their
                // requesters the new reason they wait.
                self.update_slots(|_| {});
                continue;
            }
            let mut slots = self.slots.lock().unwrap();
            if slots.refresh_machine(self.machine.as_ref()) {
                self.announce_load(&slots);
            }
        }
    }

    /// Brings folder `share`'s clone up to its repository's latest commit before task
    /// `task_id` from `id` starts in it, if it is a linked repository's clone, telling the
    /// requester. Returns a note for the task's result when the task starts from the
    /// folder as it was instead.
    async fn update_folder(
        &self,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        fresh: bool,
    ) -> Option<String> {
        use crate::github::CloneUpdate;
        let pulls = self.pulls.as_ref()?;
        let name = &share.name;
        let max_age = if fresh {
            Duration::ZERO
        } else {
            crate::github::FETCH_AGE
        };
        let (text, note) = match pulls.update(name, max_age).await {
            Ok(CloneUpdate::Current { head }) if fresh => (
                format!("starting from commit {head} of folder '{name}'"),
                None,
            ),
            Ok(CloneUpdate::NotLinked | CloneUpdate::Current { .. }) => return None,
            Ok(CloneUpdate::Moved { head, commits }) => (
                format!(
                    "updated folder '{name}' to its repository's latest commit {head} ({commits} newer commit{})",
                    if commits == 1 { "" } else { "s" }
                ),
                None,
            ),
            Ok(CloneUpdate::Kept { head, why }) => (
                format!("starting from commit {head} of folder '{name}' as it was: {why}"),
                Some(format!(
                    "Note: this task started from commit {head} of folder '{name}' as it was, not brought up to date with its repository: {why}."
                )),
            ),
            Err(e) => (
                format!("starting from folder '{name}' as it was: {e:#}"),
                Some(format!(
                    "Note: this task started from folder '{name}' as it was; it couldn't be brought up to date with its repository: {e:#}."
                )),
            ),
        };
        self.send_progress(id, task_id, Progress::new(Phase::Running, text));
        note
    }

    /// Refreshes the linked repository for the task's worktree. Reports the move (or why the
    /// work stayed put), and returns that note and any merge conflicts.
    async fn update_task_base(
        &self,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        wt: &mut Worktree,
    ) -> Result<Option<(String, Vec<String>)>> {
        use crate::github::{TaskBase, first_line};
        use crate::worktree::BaseMove;
        let Some(pulls) = &self.pulls else {
            return Ok(None);
        };
        let base: String = wt.base.chars().take(12).collect();
        let name = &share.name;
        let kept = |why: &str| {
            (
                format!("keeping the work on commit {base} of folder '{name}' as it was: {why}"),
                Vec::new(),
            )
        };
        let (text, conflicts) = match pulls.task_base(name, &wt.base).await {
            Ok(TaskBase::Unchanged) => return Ok(None),
            Ok(TaskBase::Moved { head, commits }) => match wt
                .move_to(head)
                .await
                .context("merging the task's work onto the repository's latest commit")?
            {
                BaseMove::Moved(conflicts) => {
                    let short: String = wt.base.chars().take(12).collect();
                    (
                        format!(
                            "brought up to date with the repository's latest commit {short} ({commits} newer commit{})",
                            if commits == 1 { "" } else { "s" }
                        ),
                        conflicts,
                    )
                }
                BaseMove::Kept(error) => kept(&format!(
                    "Git couldn't merge it onto the repository's latest commit ({})",
                    first_line(&error)
                )),
            },
            Ok(TaskBase::Kept { why }) => kept(&why),
            Err(error) => kept(&format!("{error:#}")),
        };
        self.send_progress(id, task_id, Progress::new(Phase::Running, text.clone()));
        Ok(Some((format!("Note: {text}."), conflicts)))
    }

    /// Whether peer `id` may have Microsoft 365 content with `labels`: a digital worker's
    /// owner (by endpoint id) may have all of it, another peer what its grant here names.
    fn may_have(&self, id: &EndpointId, labels: &[String]) -> bool {
        if self.owner_id.as_ref() == Some(id) {
            return true;
        }
        let trust = self.trust.lock().unwrap();
        trust
            .get(id)
            .and_then(|p| p.m365.as_ref())
            .is_some_and(|g| crate::factory::memory::may_have(&g.labels, labels))
    }

    /// What this agent's memory gives a task from peer `id`, ranked against `task` if
    /// the topics the peer may have (see [`Inner::may_have`]) don't fit whole.
    fn recall(&self, id: &EndpointId, task: &str) -> crate::factory::memory::Recall {
        let Some(memory) = &self.memory else {
            return crate::factory::memory::Recall::default();
        };
        memory.recall(task, |labels| self.may_have(id, labels))
    }

    /// Runs `checks` in `workspace`, `deps` first. `lock` is what `Cargo.lock` was when the task
    /// started or `deps` last passed in it, if known: `deps` says what changed since, including
    /// what the model's own checks changed by running it first.
    #[allow(clippy::too_many_arguments)]
    async fn run_task_checks(
        &self,
        id: &EndpointId,
        task_id: u64,
        workspace: &Path,
        checks: &[(&String, Option<&String>)],
        attempt: (u32, u32),
        timeout: Duration,
        lock: Option<&str>,
        baseline: Option<CheckBaseline<'_>>,
    ) -> (Vec<CheckResult>, Vec<String>) {
        let mut perf = Vec::new();
        self.run_task_checks_with(
            id, task_id, workspace, checks, attempt, timeout, lock, baseline, &mut perf,
        )
        .await
    }

    /// [`Self::run_task_checks`], with what its `perf` checks measured (see [`crate::perf`])
    /// in `perf`, replacing what an earlier attempt's measured.
    #[allow(clippy::too_many_arguments)]
    async fn run_task_checks_with(
        &self,
        id: &EndpointId,
        task_id: u64,
        workspace: &Path,
        checks: &[(&String, Option<&String>)],
        attempt: (u32, u32),
        timeout: Duration,
        lock: Option<&str>,
        mut baseline: Option<CheckBaseline<'_>>,
        perf: &mut Vec<crate::perf::PerfReport>,
    ) -> (Vec<CheckResult>, Vec<String>) {
        perf.clear();
        let (used, attempts) = attempt;
        let mut results = Vec::<CheckResult>::new();
        let mut notes = Vec::new();
        let defer_to_ci = baseline
            .as_ref()
            .is_some_and(|comparison| comparison.defer_to_ci);
        let checking = |text| {
            self.send_progress(
                id,
                task_id,
                Progress {
                    attempt: Some(used),
                    attempts: Some(attempts),
                    ..Progress::new(Phase::Checking, text)
                },
            );
        };
        // The lock update must finish before any other check uses the dependencies, and a
        // perf check before the analysis of what it measured.
        let is_deps = |name: &str| name == crate::spec::DEPS;
        let is_analysis = |name: &str| name == crate::perf::ANALYSIS;
        let ordered = checks
            .iter()
            .filter(|(name, _)| is_deps(name))
            .chain(
                checks
                    .iter()
                    .filter(|(name, _)| !is_deps(name) && !is_analysis(name)),
            )
            .chain(checks.iter().filter(|(name, _)| is_analysis(name)));
        for (i, (name, command)) in ordered.enumerate() {
            let mut text = match attempts {
                1 => String::new(),
                n => format!("attempt {used} of {n}: "),
            };
            text += &match checks.len() {
                1 => format!("running check {name}"),
                n => format!("running check {name} ({} of {n})", i + 1),
            };
            if !results.is_empty() {
                let earlier: Vec<String> = results
                    .iter()
                    .map(|r| {
                        let status = if r.passed {
                            "passed"
                        } else if r.blocks(defer_to_ci) {
                            "failed"
                        } else {
                            "left to pull request CI"
                        };
                        format!("{} {status}", r.name)
                    })
                    .collect();
                text += &format!("; {}", earlier.join(", "));
            }
            let report = |state| {
                let text = match state {
                    CheckProgress::Waiting(n) => crate::check_slots::waiting_text(n),
                    CheckProgress::Held(why) => why,
                    CheckProgress::Starting => text.clone(),
                    CheckProgress::CargoLock(changes) => changes,
                };
                checking(text);
            };
            let mut result = match command {
                Some(command) if name.as_str() == crate::perf::CHECK => {
                    // Kept with the folder's earlier runs, and compared with its baseline; the
                    // owner's SLOs are the folder's own, not the workspace's.
                    let place = match baseline.as_ref() {
                        Some(b) => {
                            let store = self
                                .worktrees_dir
                                .join(&b.share.name)
                                .join(crate::perf::STORE_DIR);
                            crate::perf::Place::of(store, Some(&b.share.path), workspace, None)
                                .await
                        }
                        None => None,
                    };
                    let slots = crate::check_slots::CheckSlots::for_user();
                    let (result, measured) = crate::perf::run(
                        slots.as_ref(),
                        name,
                        command,
                        workspace,
                        timeout,
                        None,
                        place.as_ref(),
                        report,
                    )
                    .await;
                    perf.push(measured);
                    result
                }
                Some(command) => {
                    run_check_reporting(name, command, workspace, timeout, report)
                        .await
                        .0
                }
                None if is_deps(name) => {
                    crate::evidence::refresh_cargo_lock(workspace, lock, timeout, report).await
                }
                // The tests the change adds or edits, since the commit it started from.
                None if name.as_str() == crate::spec::CHANGED => {
                    let root = baseline
                        .as_ref()
                        .map(|b| (b.share.path.clone(), self.worktrees_dir.join(&b.share.name)));
                    let start = baseline
                        .as_ref()
                        .and_then(|b| b.start)
                        .zip(root.as_ref())
                        .map(
                            |((commit, prefix), (repo, root))| crate::changed_tests::Start {
                                commit,
                                prefix,
                                repo,
                                root,
                            },
                        );
                    crate::changed_tests::run(workspace, start, timeout, &[], report).await
                }
                None => {
                    let mut result = run_built_in_reporting(name, workspace, timeout, report).await;
                    if name.as_str() == crate::perf::ANALYSIS {
                        crate::perf::verify_analysis(&mut result, workspace, perf);
                    }
                    result
                }
            };
            if !result.passed
                && name.as_str() != crate::perf::CHECK
                && let (Some(command), Some(baseline)) = (command, baseline.as_mut())
            {
                if let Some(previous) = results.iter().find(|r| r.name == result.name && !r.passed)
                {
                    result.fails_without_change = previous.fails_without_change;
                } else {
                    let comparison = baseline
                        .compare(&self.worktrees_dir, name, command, timeout, checking)
                        .await;
                    result.fails_without_change = comparison.fails_without_change;
                    notes.push(comparison.note.clone());
                }
            }
            let stopped = result.blocks(defer_to_ci) && result.stop_reason().is_some();
            results.push(result);
            if stopped {
                break;
            }
        }
        (results, notes)
    }

    /// Runs an admitted task: in its own worktree if the folder uses them, applying
    /// the requester's patch, then the model and the requested checks, retrying
    /// with the failures while attempts are left. Returns the signed evidence.
    #[allow(clippy::too_many_arguments)]
    async fn attempt_task(
        self: &Arc<Self>,
        executor: &dyn Executor,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: &LlmTask,
        origin: Option<&Origin>,
        mut ctx: TaskContext,
        share: &Share,
        leftovers: &workspace::Leftovers,
    ) -> Result<Served> {
        let use_worktree = share.worktrees && ctx.access >= Access::WorkspaceWrite;
        let _folder = (!use_worktree).then(|| self.workspaces.folder(&ctx.workspace, leftovers));
        // A linked repository's clone first gets the repository's latest commit.
        let kept = if task.question_only {
            None
        } else {
            self.update_folder(id, task_id, share, task.refresh_before_start)
                .await
        };
        let mut worktree = if use_worktree {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let branch = format!("p2p/{}/{task_id}-{stamp}", branch_part(from));
            let mut wt = Worktree::create_unique(
                &share.path,
                &self.worktrees_dir.join(&share.name),
                &branch,
            )
            .await
            .context("creating the task's worktree")?;
            // Its commits are by the folder's owner, signed when their git signs (#1208).
            wt.commit_as_owner(self.commit_author.as_deref()).await;
            // If the task stops before its work is committed (it is cancelled, or this agent
            // stops), what the model changed stays on the task's branch.
            let (subject, own) = commit_subject(task);
            let unfinished = format!(
                "{subject} (unfinished)\n\n{}Task {task_id} from {from}: it stopped before it \
                 finished. Kept by {} with Proofkin.",
                own.map(|o| format!("{o}\n\n")).unwrap_or_default(),
                self.name
            );
            wt.keep_unfinished(authorship::with_trailers(
                &unfinished,
                &[authorship::co_author(task.provider)],
            ));
            ctx.workspace = wt.path.clone();
            Some(wt)
        } else {
            None
        };
        // Drop the cleanup guard before the worktree, including on cancellation.
        let _workspace = worktree
            .as_ref()
            .map(|wt| self.workspaces.worktree(&wt.path, leftovers));
        // In a step checked with deps, the model's checks update Cargo.lock first once a
        // manifest differs from what it is at the start, before any earlier work is applied.
        let (left_to_ci, wanted) = checks_to_run(task, share, use_worktree);
        let deps = wanted.iter().any(|name| *name == crate::spec::DEPS);
        let manifests = if deps && self.task_checks.is_some() {
            Some(crate::checks_mcp::manifests(&ctx.workspace).await)
        } else {
            None
        };
        // Earlier work that no longer applies as it is (the repository moved on since it was
        // made) is merged onto the worktree's commit, its conflicts left for the model.
        let applied = match (&task.patch, &worktree) {
            (Some(patch), Some(wt)) => wt.apply(patch).await?,
            _ => crate::worktree::Applied::default(),
        };
        // What the runtime's deps says changed in Cargo.lock is since the work started, or deps
        // last passed: the model's checks may have updated it already.
        let mut lock = if deps {
            crate::evidence::cargo_lock(&ctx.workspace).await
        } else {
            None
        };
        // (name, owner command); built-in checks have no command.
        let checks: Vec<(&String, Option<&String>)> = wanted
            .iter()
            .copied()
            .filter_map(|name| {
                if crate::spec::is_built_in(name) {
                    Some((name, None))
                } else {
                    share.checks.get(name).map(|command| (name, Some(command)))
                }
            })
            .collect();
        let defer_to_ci = task.for_pull_request && use_worktree && share.pull_requests;
        let direct_base = if worktree.is_none()
            && checks
                .iter()
                .any(|(name, cmd)| cmd.is_some() || name.as_str() == crate::spec::CHANGED)
        {
            Worktree::check_base(&share.path).await.ok()
        } else {
            None
        };
        // The model may run those checks itself while it works; they run again after it,
        // and only those runs count (see crate::checks_mcp).
        let commands: Vec<(String, String)> = checks
            .iter()
            .filter_map(|(name, command)| command.map(|c| ((*name).clone(), c.clone())))
            .collect();
        if let Some(program) = &self.task_checks
            && !commands.is_empty()
            && task.provider != Provider::Codex
        {
            ctx.mcp.insert(
                crate::checks_mcp::SERVER.to_owned(),
                crate::checks_mcp::server(
                    program,
                    &ctx.workspace,
                    &commands,
                    manifests.as_deref(),
                )?,
            );
        }
        // A Work IQ server becomes this task's own address on this machine, with a bearer
        // that stops working when the task ends: the model never gets the account's token.
        // What it sees is for the task's requester (a grant revoked since counts). A task for
        // the owner may change Microsoft 365, each change signed off by them, but not a plan
        // step's: plans propose changes, and an apply step makes them.
        let mut workiq_sessions = Vec::new();
        for (name, def) in ctx.mcp.iter_mut().filter(|(_, def)| def.workiq) {
            let gateway = self
                .workiq_gateway
                .as_ref()
                .context("this agent doesn't serve Work IQ")?;
            let context = self.workiq_audience(id, from)?;
            let owners = matches!(context.audience, crate::workiq::content::Audience::Local);
            let sign_off = (owners && origin.is_none_or(|o| o.step.is_none()))
                .then(|| self.owner_sign_off(id, origin, task));
            let (server, session) = gateway
                .open(def, context, sign_off)
                .await
                .with_context(|| format!("MCP server '{name}'"))?;
            *def = server;
            workiq_sessions.push(session);
        }
        // Chat has no folder MCP servers. The worker's owner can use its Work IQ, read only.
        if task.question_only
            && task.provider != Provider::Codex
            && let Some(gateway) = self.chat_workiq_gateway(id)
        {
            use crate::mcp::McpServer;
            use crate::workiq::audit::{CallContext, Purpose};
            use crate::workiq::gateway::SERVER;

            let (server, session) = gateway
                .open(
                    &McpServer::workiq(Vec::new()),
                    CallContext::local(Purpose::ChatAsk),
                    None,
                )
                .await
                .context("MCP server 'workiq'")?;
            ctx.mcp.insert(SERVER.to_owned(), server);
            workiq_sessions.push(session);
        }
        // A lead turn's model reaches its lead's tools through this agent: each call goes to
        // the requester, which runs it.
        let _lead_tools = match &task.lead {
            Some(_) => {
                let (server, tools) = lead::open(self, *id, task_id).await?;
                ctx.mcp.insert(lead::SERVER.to_owned(), server);
                Some(tools)
            }
            None => None,
        };
        let attempts = task.attempts.unwrap_or(1).clamp(1, MAX_ATTEMPTS);
        let mut prompt = task.clone();
        // The skill the folder's owner saved goes first among the task's instructions, unless
        // its step follows skills of its own.
        let folder_skill = crate::repo_skill::for_task(share, task);
        let own_prompt = match folder_skill {
            Some(skill) => skill.prompt(&share.name, &task.prompt),
            None => task.prompt.clone(),
        };
        // Conflicts merging the earlier work left come first: the model resolves them, then
        // does the task.
        let task_prompt = if applied.conflicts.is_empty() {
            own_prompt
        } else {
            crate::evidence::merge_prompt(
                &own_prompt,
                &crate::worktree::conflicts_named(&applied.conflicts),
            )
        };
        let task_prompt = if checks.is_empty() || origin.is_none_or(|origin| origin.step.is_none())
        {
            task_prompt
        } else {
            let own = task_prompt
                .strip_prefix(crate::boundary::DIRECTIVE)
                .unwrap_or(&task_prompt);
            crate::boundary::guard(&format!(
                "The worker runs these checks after you finish: {}.
{WORKER_CHECK_GUIDANCE}

Your task:
{own}",
                checks
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        };
        // What its memory knows goes in front of the task, for a requester who may have
        // it; every attempt gets it.
        let (recall, pinned) = if task.question_only {
            (Default::default(), None)
        } else {
            (
                self.recall(id, &task.prompt),
                self.deployed.as_ref().and_then(|d| d.current().ok()),
            )
        };
        let asked = recall.prompt(&task_prompt);
        let asked = match &pinned {
            Some(pinned) => pinned.prompt(&asked),
            None => asked,
        };
        prompt.prompt = asked.clone();
        // The model it asked for (allowed: checked when it was admitted), else the
        // default; the same for its reasoning effort. Settings changed since it was
        // admitted apply: it fails if they no longer allow what it asks for.
        let choice = {
            let models = self.models.lock().unwrap();
            if task.question_only || task.exact_effort {
                crate::models::check_chat_selection(
                    &models,
                    &self.offers.lock().unwrap(),
                    task.provider,
                    task.model.as_deref(),
                    task.effort.as_deref(),
                )
                .map_err(|error| {
                    if task.question_only {
                        QuestionFailure::Selection.with_detail(format!("{error:#}"))
                    } else {
                        error
                    }
                })?;
            }
            crate::models::choice(&models, task.provider)
        };
        prompt.exact_effort |= task.question_only && task.effort.is_some();
        prompt.model = choice.pick(task.model.as_deref())?;
        prompt.effort = choice.pick_effort(task.effort.as_deref())?;
        // The context window too: one this agent's owner doesn't allow runs on the largest
        // allowed, and the result says so. What it is for the model is the provider's.
        let (window, mut refused_window) = choice.pick_context(task.context_window.as_deref())?;
        prompt.context_window = Some(window);
        use crate::retro::{AttemptEnd, Observation};

        let routes: &[Route] = pinned.as_ref().map_or(&[], |p| &p.routes);
        let mut tried = vec![Route {
            provider: prompt.provider,
            model: prompt.model.clone(),
            effort: prompt.effort.clone(),
        }];
        let mut first_error = None;
        let mut fallback: Option<Fallback> = None;
        let report = |attempt, observation: Observation| {
            if origin.is_some_and(|origin| origin.run.is_some()) {
                self.send_progress(id, task_id, observation.progress(attempt, attempts));
            }
        };
        let mut results = Vec::<CheckResult>::new();
        let mut perf_reports = Vec::<crate::perf::PerfReport>::new();
        let (mut reports, mut used) = (Vec::<String>::new(), 0);
        let mut check_comparisons = CheckComparisons::new();
        let mut failed_before = Vec::<String>::new();
        // The last attempt ended because the model's run stopped, not because checks failed.
        let mut stopped_before = false;
        let mut stopped = None;
        // The model that did the work, its effort and its context window: the latest
        // attempt's, as its provider says. What the attempts used, added up.
        let (mut model, mut effort, mut usage) = (None, None, None::<Usage>);
        let mut window_used = None;
        let mut updates = Vec::new();
        let mut resolving_update = false;
        let mut fallback_progress = None;
        while used < attempts || resolving_update || fallback_progress.is_some() {
            let resolving = std::mem::take(&mut resolving_update);
            let switching = fallback_progress.take();
            if !resolving && switching.is_none() {
                used += 1;
            }
            let text = match (switching, attempts, used) {
                (Some(text), _, _) => text,
                _ if resolving => {
                    "the model is resolving conflicts from the repository update".to_owned()
                }
                (_, 1, _) => "the model is working".to_owned(),
                (_, n, 1) => format!("attempt 1 of {n}: the model is working"),
                (_, n, k) if stopped_before => format!(
                    "attempt {k} of {n}: the model is working, going on from where its last run stopped"
                ),
                (_, n, k) => format!(
                    "attempt {k} of {n}: the model is working, told what failed ({})",
                    failed_before.join(", ")
                ),
            };
            let progress = Progress {
                attempt: Some(used),
                attempts: Some(attempts),
                ..Progress::new(Phase::Running, text)
            };
            self.send_progress(id, task_id, progress.clone());
            let activity = (prompt.provider == Provider::Copilot && !task.question_only)
                .then(ActivityReporter::default);
            let ran = if let Some(activity) = &activity {
                activity
                    .during(
                        executor.execute_with_activity(&prompt, &ctx, Some(activity)),
                        |activity| {
                            self.send_progress(
                                id,
                                task_id,
                                Progress {
                                    activity: Some(activity),
                                    ..progress.clone()
                                },
                            );
                        },
                    )
                    .await
            } else {
                executor.execute(&prompt, &ctx).await
            };
            let ran = match ran {
                Ok(ran) => ran,
                // Questions never retry or make workspace changes. Keep the error type for audit.
                Err(error) if task.question_only => return Err(error),
                // A provider failure goes on on the next route its release passed on. With
                // none it can run on, and no switch yet, it is handled as before: retried.
                Err(error)
                    if routes.len() >= 2
                        && AttemptEnd::stopped(&error) != AttemptEnd::ModelTimedOut
                        && (tried.len() > 1
                            || next_fallback(
                                routes,
                                &tried,
                                &self.models.lock().unwrap(),
                                !ctx.mcp.is_empty(),
                            )
                            .is_some()) =>
                {
                    let route = tried.last().unwrap();
                    let why = crate::redact::redact(&format!("{error:#}")).0;
                    let first = first_error.get_or_insert_with(|| why.clone());
                    let next = next_fallback(
                        routes,
                        &tried,
                        &self.models.lock().unwrap(),
                        !ctx.mcp.is_empty(),
                    );
                    report(
                        used,
                        Observation::AttemptEnded {
                            reason: AttemptEnd::ModelStopped,
                        },
                    );
                    let Some(next) = next else {
                        stopped = Some(format!("the model's run stopped: {first}"));
                        reports.push(format!("{route}'s run failed: {why}"));
                        results.clear();
                        break;
                    };
                    reports.push(format!(
                        "{route}'s run failed: {why}; continuing on {next}."
                    ));
                    let evaluated = "another model its release passed its evaluation on";
                    fallback_progress = Some(format!(
                        "{route}'s run failed: going on on {next}, {evaluated}"
                    ));
                    prompt.provider = next.provider;
                    prompt.model.clone_from(&next.model);
                    prompt.effort.clone_from(&next.effort);
                    // The window it asked for, as the next route's provider allows: the
                    // backend resolves it for the next model.
                    let next_choice =
                        crate::models::choice(&self.models.lock().unwrap(), next.provider);
                    let (window, refused) =
                        next_choice.pick_context(task.context_window.as_deref())?;
                    prompt.context_window = Some(window);
                    refused_window = refused;
                    tried.push(next.clone());
                    prompt.prompt = self
                        .resume_after_stop(
                            task_id,
                            &asked,
                            &why,
                            worktree.as_ref(),
                            activity.as_ref(),
                        )
                        .await;
                    continue;
                }
                // The run stopped before the model finished (it ran out of time, or its
                // provider failed): the next attempt goes on from what it changed.
                Err(e) if used < attempts => {
                    report(
                        used,
                        Observation::AttemptEnded {
                            reason: AttemptEnd::stopped(&e),
                        },
                    );
                    let why = format!("{e:#}");
                    reports.push(format!("The model's run stopped before it finished: {why}"));
                    reports.push(format!(
                        "Attempt {} of {attempts}, after the model's run stopped",
                        used + 1
                    ));
                    stopped_before = true;
                    prompt.prompt = self
                        .resume_after_stop(
                            task_id,
                            &asked,
                            &why,
                            worktree.as_ref().filter(|_| activity.is_some()),
                            activity.as_ref(),
                        )
                        .await;
                    continue;
                }
                Err(e) => {
                    report(
                        used,
                        Observation::AttemptEnded {
                            reason: AttemptEnd::stopped(&e),
                        },
                    );
                    stopped = Some(format!("the model's run stopped: {e:#}"));
                    reports.push(format!("{e:#}"));
                    results.clear();
                    break;
                }
            };
            if let Some(error) = &first_error
                && tried.len() > 1
                && fallback
                    .as_ref()
                    .is_none_or(|f| tried.last() != Some(&f.to))
            {
                fallback = Some(Fallback {
                    from: tried[0].clone(),
                    to: tried.last().unwrap().clone(),
                    error: error.chars().take(300).collect(),
                });
                // A new route's answer must not inherit another model's details.
                model = None;
                effort = None;
                window_used = None;
            }
            model = ran.model.or(model);
            effort = ran.effort.or(effort);
            window_used = ran.context.or(window_used);
            usage = Usage::sum(usage.iter().chain(ran.usage.iter()));
            reports.push(ran.output);
            // Nothing is committed with conflict markers: an attempt that leaves any fails, and
            // the next one is told where they are.
            if let Some(wt) = &mut worktree {
                let found = wt
                    .conflict_markers()
                    .await
                    .context("looking for conflict markers")?;
                if !found.is_empty() {
                    report(
                        used,
                        Observation::AttemptEnded {
                            reason: AttemptEnd::ConflictMarkers,
                        },
                    );
                    let named = crate::worktree::markers_named(&found);
                    failed_before = vec!["conflict markers".to_owned()];
                    stopped_before = false;
                    if used < attempts {
                        reports.push(format!(
                            "Attempt {} of {attempts}, after conflict markers were left in \
                             {named}",
                            used + 1
                        ));
                        prompt.prompt = crate::evidence::markers_prompt(&asked, &named, false);
                        continue;
                    }
                    let mut why = format!("conflict markers are left in {named}");
                    why += &keep_unfinished_work(
                        wt,
                        task,
                        task_id,
                        from,
                        &self.name,
                        "conflict markers were left in it",
                    )
                    .await;
                    let made = changes_made(&workiq_sessions);
                    if !made.is_empty() {
                        why += &format!("\n\n{made}");
                    }
                    let why = with_task_notes(why, &updates);
                    bail!("{why}");
                }
                let base = wt.base.clone();
                if let Some((note, conflicts)) =
                    self.update_task_base(id, task_id, share, wt).await?
                {
                    // The repository's newer commits may have changed Cargo.lock too: deps then
                    // says only what it changes itself.
                    if wt.base != base {
                        lock = None;
                    }
                    updates.push(note);
                    if !conflicts.is_empty() {
                        let named = conflicts_named(&conflicts);
                        prompt.prompt = crate::evidence::markers_prompt(&asked, &named, true);
                        resolving_update = true;
                        continue;
                    }
                }
                if let Some(dependent) = &task.work_required_by
                    && !wt
                        .has_changes()
                        .await
                        .context("looking for worktree changes")?
                {
                    let why = format!(
                        "{}{dependent} builds on this step's work",
                        crate::evidence::NO_CHANGES
                    );
                    report(
                        used,
                        Observation::AttemptEnded {
                            reason: AttemptEnd::NoChanges,
                        },
                    );
                    let reply = reports.last().map_or("", String::as_str);
                    if used == attempts {
                        let reply = reply.trim_end();
                        if reply.is_empty() {
                            bail!("{why}");
                        }
                        bail!("{reply}\n\n{why}");
                    }
                    prompt.prompt = crate::evidence::no_changes_prompt(&asked, &why, reply);
                    reports.push(format!(
                        "Attempt {} of {attempts}, after the previous attempt failed: {why}",
                        used + 1
                    ));
                    failed_before = vec![why];
                    stopped_before = false;
                    continue;
                }
            }
            let start = worktree
                .as_ref()
                .map(|wt| (wt.base.as_str(), Path::new("")))
                .or_else(|| {
                    direct_base
                        .as_ref()
                        .map(|(head, prefix)| (head.as_str(), prefix.as_path()))
                });
            let baseline = CheckBaseline {
                share,
                start,
                defer_to_ci,
                comparisons: &mut check_comparisons,
                caused: None,
                limit_from_history: false,
            };
            let (checked, notes) = self
                .run_task_checks_with(
                    id,
                    task_id,
                    &ctx.workspace,
                    &checks,
                    (used, attempts),
                    CHECK_TIMEOUT,
                    lock.as_deref(),
                    Some(baseline),
                    &mut perf_reports,
                )
                .await;
            results = checked;
            for note in notes {
                if !updates.contains(&note) {
                    updates.push(note);
                }
            }
            for result in &results {
                // A later attempt may need no lock update, but earlier updates are part of
                // the step's work too. Keep them in the signed output and the run report.
                if result.name == crate::spec::DEPS && result.passed {
                    updates.push(if attempts == 1 {
                        result.output.clone()
                    } else {
                        format!("Attempt {used}, check deps: {}", result.output)
                    });
                }
                report(
                    used,
                    Observation::Check {
                        check: result.into(),
                    },
                );
            }
            // The next attempt's deps says what changed since this one passed. The model's next
            // run updates Cargo.lock first only after a manifest changes from what it is now.
            if results
                .iter()
                .any(|r| r.name == crate::spec::DEPS && r.passed)
            {
                lock = crate::evidence::cargo_lock(&ctx.workspace).await;
                if let Some(server) = ctx.mcp.get_mut(crate::checks_mcp::SERVER) {
                    crate::checks_mcp::deps_passed(server, &ctx.workspace).await;
                }
            }
            let passed = results.iter().all(|r| !r.blocks(defer_to_ci));
            failed_before = results
                .iter()
                .filter(|r| r.blocks(defer_to_ci) && r.stop_reason().is_none())
                .map(|r| r.name.clone())
                .collect();
            // Only a check that found a problem in the work costs a retry. If the machine
            // stopped the checks, send the work back so a squad can finish it elsewhere.
            if failed_before.is_empty()
                && let Some(why) = results
                    .iter()
                    .filter(|r| r.blocks(defer_to_ci))
                    .find_map(CheckResult::stop_reason)
            {
                report(
                    used,
                    Observation::AttemptEnded {
                        reason: AttemptEnd::Interrupted,
                    },
                );
                used -= 1;
                reports.push(format!("The task stopped: {why}"));
                stopped = Some(why);
                break;
            }
            report(
                used,
                Observation::AttemptEnded {
                    reason: if passed {
                        AttemptEnd::Finished
                    } else {
                        AttemptEnd::ChecksFailed
                    },
                },
            );
            if passed {
                break;
            }
            stopped_before = false;
            if used < attempts {
                reports.push(format!(
                    "Attempt {} of {attempts}, after these checks failed: {}",
                    used + 1,
                    failed_before.join(", ")
                ));
            }
            prompt.prompt = retry_prompt_with_ci(&asked, &results, defer_to_ci);
        }
        // Checks verified it: what it did is a lesson, with the labels of what it was given.
        if !results.is_empty()
            && results.iter().all(|r| r.passed)
            && let Some(memory) = &self.memory
        {
            use crate::knowledge::union_labels;
            let mut labels = union_labels(&recall.labels, &task.m365);
            for part in &task.context {
                labels = union_labels(&labels, &part.labels);
            }
            // What its model read through Work IQ has labels nobody here learned: a lesson
            // made from it is kept from every peer.
            if !workiq_sessions.is_empty() {
                let unknown = [crate::workiq::content::UNKNOWN.to_owned()];
                labels = union_labels(&labels, &unknown);
            }
            let lesson = crate::factory::memory::Lesson {
                title: task
                    .title
                    .clone()
                    .unwrap_or_else(|| crate::llm::title_of(&task.prompt)),
                from: from.to_owned(),
                checks: results.iter().map(|r| r.name.clone()).collect(),
                output: crate::redact::redact(reports.last().map_or("", String::as_str)).0,
                labels,
            };
            if let Err(e) = memory.learn(&lesson) {
                eprintln!("{}: {e:#}", self.name);
            }
        }
        // Each later attempt's report follows a line saying why it was made.
        let mut output = String::new();
        for (i, part) in reports.iter().enumerate() {
            if i > 0 {
                output += "\n\n";
            }
            output += if i == 0 {
                part.as_str()
            } else {
                part.trim_end()
            };
        }
        if let Some(note) = &kept {
            output = format!("{}\n\n{note}", output.trim_end());
        }
        output = with_task_notes(output, &updates);
        for r in &mut results {
            r.output = crate::redact::redact(&r.output).0;
        }
        let mut evidence = Evidence::new(
            EvidenceKind::Task,
            &self.name,
            self.endpoint.id(),
            *id,
            task_id,
        );
        evidence.provider = Some(task.provider);
        evidence.share = Some(share.name.clone());
        evidence.prompt_sha256 = sha256_hex(task.prompt.as_bytes());
        // Checked when the task was admitted.
        evidence.context =
            crate::evidence::context_uses(&task.prompt, &task.context).unwrap_or_default();
        evidence
            .context
            .extend(crate::evidence::marked_use(&task.prompt, &task.m365).unwrap_or_default());
        // The knowledge its memory gave it, by hash: with Microsoft 365 labels, in the signed
        // record, so its requester marks what it does with the result; without, only in the
        // output's summary, which requesters from before work context verify as before.
        let (labeled, plain): (Vec<_>, Vec<_>) = recall
            .used
            .iter()
            .cloned()
            .partition(|used| !used.labels.is_empty());
        evidence.context.extend(labeled);
        evidence.attempts = used;
        evidence.checks = results;
        evidence.perf = perf_reports;
        evidence.left_to_ci = left_to_ci;
        evidence.fallback = fallback.clone();
        // The agent it worked as: its own release, else what its requester asked for.
        evidence.agent = pinned
            .as_ref()
            .map(|p| p.label())
            .or_else(|| task.agent.clone().filter(|a| a.len() <= 140));
        let mut patch = None;
        if let Some(wt) = &worktree {
            self.send_progress(
                id,
                task_id,
                Progress::new(Phase::Committing, "committing the work"),
            );
            let (subject, own) = commit_subject(task);
            let mut message = subject;
            if let Some(own) = own {
                message += &format!("\n\n{own}");
            }
            message += &format!(
                "\n\nTask {task_id} from {from}, done by {} with Proofkin.",
                self.name
            );
            // The issues it is for (checked: they come from the peer), as trailers a
            // pull request from the branch closes them by; then the AI agent and the model
            // that made the change (#1208).
            let mut trailers: Vec<String> = task
                .issues
                .iter()
                .filter(|r| crate::tracker::valid_ref(r))
                .take(20)
                .map(|r| format!("Refs: {r}"))
                .collect();
            trailers.extend(authorship::ai_trailers(prompt.provider, model.as_deref()));
            message = authorship::with_trailers(&message, &trailers);
            if stopped.is_some() {
                message = unfinished_message(task, task_id, from, &self.name, "the task stopped");
            }
            match wt.commit(&message).await {
                Ok((mut commit, text)) => {
                    if stopped.is_some() {
                        output += &unfinished_location(&commit);
                    }
                    if !deps {
                        match wt.missing_cargo_lock_update(&commit).await {
                            Ok(true) => {
                                output += "\n\n";
                                output += crate::cargo_deps::MISSING_UPDATE;
                            }
                            Ok(false) => {}
                            Err(error) => eprintln!(
                                "{}: could not compare Cargo manifests for task {task_id}: {error:#}",
                                self.name
                            ),
                        }
                    }
                    // It says when earlier work was merged onto the repository.
                    commit.merged = applied.merged.then_some(crate::evidence::Merged {
                        conflicts: applied.conflicts,
                    });
                    evidence.git = Some(commit);
                    patch = text;
                }
                Err(e) if stopped.is_some() => {
                    output += &format!("\n\nCouldn't commit the kept work: {e:#}");
                }
                Err(e) => return Err(e),
            }
        }
        // Results leave this machine: secrets the model or a check printed stay here.
        output = crate::redact::redact_with_note(&output, &self.name);
        // The model is named in the signed output, with its reasoning effort and context
        // window, so the record vouches for them too (older requesters verify it as
        // before: it is part of the output's hash).
        let window_used = crate::models::ContextUsed::with_refused(window_used, refused_window);
        let mut summary = model
            .as_deref()
            .map(|m| {
                format!(
                    "**Model** `{m}` ({}){}{}\n",
                    fallback.as_ref().map_or(task.provider, |f| f.to.provider),
                    effort
                        .as_deref()
                        .map(|e| format!(", {e} reasoning"))
                        .unwrap_or_default(),
                    window_used
                        .as_ref()
                        .and_then(crate::models::ContextUsed::describe)
                        .map(|w| format!(", {w}"))
                        .unwrap_or_default()
                )
            })
            .unwrap_or_default();
        summary += &evidence.summary_deferring(defer_to_ci);
        for used in &plain {
            summary += &crate::evidence::context_line(&self.name, used);
        }
        // The skill its owner saved for the folder, by its hash, when the task followed it.
        if let Some(skill) = folder_skill {
            summary += &skill.summary_line(&share.name);
        }
        // Last, the Microsoft 365 changes its model made, each signed off by the owner.
        summary += &changes_made(&workiq_sessions);
        if !summary.is_empty() {
            output = format!("{}\n\n---\n{summary}", output.trim_end());
        }
        let evidence = evidence.sign(&output, self.endpoint.secret_key());
        // The signed record stays with the commit, so a pull request from the branch
        // can carry it. Best effort: the requester has the record either way.
        if stopped.is_none()
            && let (Some(wt), Some(commit)) = (
                &worktree,
                evidence.git.as_ref().and_then(|g| g.commit.as_deref()),
            )
            && let Ok(record) = serde_json::to_string(&evidence)
        {
            let _ = wt.note(commit, &record).await;
        }
        Ok(Served {
            ok: stopped.is_none() && evidence.checks.iter().all(|r| !r.blocks(defer_to_ci)),
            output,
            evidence,
            patch,
            stopped: stopped.map(|why| clean_stop_reason(&why)),
            // Results name the model with its effort and context window: every version
            // shows it as it is.
            model: crate::models::shown_model(model, effort.as_deref(), window_used.as_ref()),
            fallback,
            usage,
        })
    }

    async fn resume_after_stop(
        &self,
        task_id: u64,
        asked: &str,
        why: &str,
        worktree: Option<&Worktree>,
        activity: Option<&ActivityReporter>,
    ) -> String {
        let changes = if let Some(wt) = worktree {
            match wt.diff_stat().await {
                Ok(stat) => Some(stat),
                Err(error) => {
                    eprintln!(
                        "{}: could not summarize the worktree for task {task_id}: {error:#}",
                        self.name
                    );
                    None
                }
            }
        } else {
            None
        };
        let (checks, notes) = activity.map_or_else(Default::default, ActivityReporter::handoff);
        crate::evidence::resume_prompt(asked, why, changes.as_deref(), &checks, &notes)
    }
}

fn with_task_notes(mut output: String, notes: &[String]) -> String {
    for note in notes {
        output.truncate(output.trim_end().len());
        output += "\n\n";
        output += note;
    }
    output
}

/// The section a task's result ends with for the Microsoft 365 changes its Work IQ sessions
/// made (see [`crate::workiq::changes::made_section`]); empty when they made none.
fn changes_made(sessions: &[crate::workiq::gateway::SessionGuard]) -> String {
    let made: Vec<String> = sessions.iter().flat_map(|s| s.changes()).collect();
    crate::workiq::changes::made_section(&made)
}

/// Commits what is left of `task`'s work in `wt` when the task fails before it is done (`why`),
/// so it can be looked at or gone on from: where it is, for the task's result (empty if
/// nothing was left). `name` is the agent's.
async fn keep_unfinished_work(
    wt: &Worktree,
    task: &LlmTask,
    task_id: u64,
    from: &str,
    name: &str,
    why: &str,
) -> String {
    let message = unfinished_message(task, task_id, from, name, why);
    match wt.commit(&message).await {
        Ok((record, _)) => unfinished_location(&record),
        Err(_) => String::new(),
    }
}

fn unfinished_message(task: &LlmTask, task_id: u64, from: &str, name: &str, why: &str) -> String {
    let (subject, own) = commit_subject(task);
    let message = format!(
        "{subject} (unfinished)\n\n{}Task {task_id} from {from}: {why}. Kept by {name} with \
         Proofkin.",
        own.map(|o| format!("{o}\n\n")).unwrap_or_default()
    );
    authorship::with_trailers(&message, &[authorship::co_author(task.provider)])
}

fn unfinished_location(record: &GitCommit) -> String {
    if let Some(commit) = &record.commit {
        return format!(
            " (what it changed is on branch {}, commit {})",
            record.branch,
            commit.chars().take(12).collect::<String>()
        );
    }
    String::new()
}

fn clean_stop_reason(why: &str) -> String {
    let why = crate::redact::redact(why).0;
    crate::runs::one_line(&why)
        .chars()
        .filter(|c| !c.is_control())
        .take(500)
        .collect()
}

/// The subject of the commit of `task`'s work, and the line under it, if any: the title of
/// the issue it works on with its own title under it, else its own title (else its first
/// line's).
fn commit_subject(task: &LlmTask) -> (String, Option<String>) {
    let first = task.prompt.lines().next().unwrap_or_default();
    let own = task
        .title
        .as_deref()
        .map(crate::llm::title_of)
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| crate::llm::title_of(first));
    match task
        .subject
        .as_deref()
        .map(crate::llm::title_of)
        .filter(|s| !s.is_empty() && *s != own)
    {
        Some(subject) => (subject, Some(own).filter(|o| !o.is_empty())),
        None => (own, None),
    }
}

/// A peer's models as its hello says, kept only as far as they make sense: well-formed
/// names, at most 50 per provider, a default only if it is one of the allowed, and
/// reasoning efforts only if they are ones (the default only if allowed).
fn clean_models(models: crate::models::Models) -> crate::models::Models {
    let ok = |m: &String| crate::models::check_name(m).is_ok();
    let effort_ok = |e: &String| crate::models::check_effort(e).is_ok();
    models
        .into_iter()
        .map(|(provider, choice)| {
            let allowed: Vec<String> = choice.allowed.into_iter().filter(ok).take(50).collect();
            let default = choice.default.filter(ok).filter(|d| {
                allowed.is_empty() || allowed.iter().any(|m| m.eq_ignore_ascii_case(d))
            });
            let mut efforts: Vec<String> = Vec::new();
            for effort in choice.efforts.iter().filter(|e| effort_ok(e)) {
                let effort = effort.to_ascii_lowercase();
                if !efforts.contains(&effort) {
                    efforts.push(effort);
                }
            }
            efforts.sort_by_key(|e| crate::models::EFFORTS.iter().position(|x| x == e));
            let effort = choice
                .effort
                .filter(effort_ok)
                .map(|e| e.to_ascii_lowercase())
                .filter(|e| efforts.is_empty() || efforts.contains(e));
            // Its context windows: known names only, `default` always among them.
            let mut contexts: Vec<String> = Vec::new();
            for context in choice
                .contexts
                .iter()
                .filter(|c| crate::models::is_context(c))
            {
                let context = context.trim().to_ascii_lowercase();
                if !contexts.contains(&context) {
                    contexts.push(context);
                }
            }
            if !contexts.is_empty() && !contexts.iter().any(|c| c == "default") {
                contexts.push("default".to_owned());
            }
            if contexts.len() == crate::models::CONTEXTS.len() {
                contexts.clear();
            }
            contexts.sort_by_key(|c| crate::models::CONTEXTS.iter().position(|x| x == c));
            let context = choice
                .context
                .filter(|c| crate::models::is_context(c))
                .map(|c| c.trim().to_ascii_lowercase())
                .filter(|c| contexts.is_empty() || contexts.contains(c));
            (
                provider,
                crate::models::ModelChoice {
                    default,
                    allowed,
                    effort,
                    efforts,
                    context,
                    contexts,
                },
            )
        })
        .filter(|(_, choice)| !choice.is_empty())
        .collect()
}

/// A connection to peer `id` in its handshake, counted in [`Inner::handshaking`] until
/// this is dropped (registered, refused or failed).
struct Handshake<'a> {
    inner: &'a Inner,
    id: EndpointId,
}

impl<'a> Handshake<'a> {
    fn begin(inner: &'a Inner, id: EndpointId) -> Self {
        *inner.handshaking.lock().unwrap().entry(id).or_default() += 1;
        Self { inner, id }
    }
}

impl Drop for Handshake<'_> {
    fn drop(&mut self) {
        let mut handshaking = self.inner.handshaking.lock().unwrap();
        if let Some(n) = handshaking.get_mut(&self.id) {
            *n -= 1;
            if *n == 0 {
                handshaking.remove(&self.id);
            }
        }
    }
}

/// A dial to peer `id`, in [`Inner::dialing`] until this is dropped: once its connection's
/// handshake ends (registered, refused or failed), or its connecting failed. Another dial
/// to the peer meanwhile (e.g. `keep_connected` right after an explicit connect, or gossip)
/// is skipped: two connections from one side, in their handshakes at once, could be kept
/// differently by the two sides, each closing the one the other kept.
struct Dialing {
    inner: Arc<Inner>,
    id: EndpointId,
}

impl Dialing {
    fn begin(inner: &Arc<Inner>, id: EndpointId) -> Option<Self> {
        inner.dialing.lock().unwrap().insert(id).then(|| Self {
            inner: inner.clone(),
            id,
        })
    }
}

impl Drop for Dialing {
    fn drop(&mut self) {
        self.inner.dialing.lock().unwrap().remove(&self.id);
    }
}

/// Runs a connection to a peer: dialed by this agent (with its [`Dialing`]) or accepted.
async fn run_connection(
    inner: Arc<Inner>,
    conn: Connection,
    mut send: SendStream,
    recv: RecvStream,
    dialed: Option<Dialing>,
) -> Result<()> {
    let outbound = dialed.is_some();
    let peer_id = conn.remote_id();
    let handshake = Handshake::begin(&inner, peer_id);
    let mut lines = BufReader::new(recv).lines();

    let advertised_upgrade = inner.allows_peer_upgrade(&peer_id);
    let advertised_control = inner.allows_peer_control(&peer_id);
    let hello = Message::Hello {
        name: inner.name.clone(),
        version: Some(inner.upgrades.version.clone()),
        addr: inner.endpoint.addr(),
        capabilities: inner.capabilities(),
        shares: inner.shares_for(&peer_id),
        owner: inner.owner.clone(),
        role: inner.role.clone(),
        models: inner.models_offered(),
        offers: inner.offers_for(Some(&inner.capabilities())),
        agent: inner
            .deployed
            .as_ref()
            .and_then(|d| d.current().ok())
            .map(|p| p.label()),
        catalog: inner.catalog_for(&peer_id),
        private_chat: inner.private_chat,
        exact_effort: inner.executor.is_some(),
        chat_context: true,
        chat_workiq: inner.chat_workiq_gateway(&peer_id).is_some(),
        can_upgrade: advertised_upgrade,
        can_control: advertised_control,
        lead_turns: inner.runs_lead_turns(),
        check_runs: true,
        reviews: inner.reviews_for(&peer_id),
        recovery: inner.recovery,
    };
    if let Message::Hello { catalog, .. } = &hello {
        inner
            .catalog_sent
            .lock()
            .unwrap()
            .insert(peer_id, catalog.clone());
    }
    write_message(&mut send, &hello).await?;
    let first = tokio::time::timeout(HELLO_WAIT, lines.next_line())
        .await
        .map_err(|_| anyhow!("no hello within {}s", HELLO_WAIT.as_secs()))??
        .context("peer closed before hello")?;
    let Message::Hello {
        name: announced,
        version,
        addr,
        capabilities,
        shares,
        owner,
        role,
        models,
        offers,
        agent,
        catalog,
        private_chat,
        exact_effort,
        chat_context,
        chat_workiq,
        can_upgrade,
        can_control,
        lead_turns,
        check_runs,
        reviews,
        recovery,
    } = serde_json::from_str(&first)?
    else {
        bail!("expected hello");
    };
    // Gossiped addresses must belong to the authenticated peer.
    let addr = EndpointAddr::from_parts(peer_id, addr.addrs);
    let name = inner
        .trust
        .lock()
        .unwrap()
        .get(&peer_id)
        .map(|p| p.name.clone())
        .unwrap_or(announced);
    if let Some(recovery) = recovery {
        inner.remember_recovery(peer_id, recovery);
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let close = Arc::new(Notify::new());
    let conn_id = inner.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let handle = PeerHandle {
        conn_id,
        name: name.clone(),
        version: version
            .map(|v| v.strip_prefix('v').unwrap_or(&v).to_owned())
            .filter(|v| !v.is_empty() && v.len() <= 64 && !v.chars().any(char::is_control)),
        can_upgrade,
        advertised_upgrade,
        can_control,
        advertised_control,
        control_scope: crate::protocol::ControlScope::default(),
        advertised_scope: crate::protocol::ControlScope::default(),
        availability: None,
        legacy_control: None,
        sent_availability: None,
        sent_withheld_load: None,
        folders: None,
        standby_goodbye: false,
        addr,
        offers: crate::models::clean_offers(offers, &capabilities),
        capabilities,
        shares,
        owner,
        role,
        agent: agent.filter(|a| a.len() <= 140 && !a.chars().any(char::is_control)),
        load: None,
        machine: None,
        models: clean_models(models),
        private_chat,
        exact_effort,
        chat_workiq,
        lead_turns,
        check_runs,
        reviews: peer_reviews::clean_reviews(reviews),
        context_conn: chat_context.then(|| conn.clone()),
        tx: tx.clone(),
        close: close.clone(),
    };
    let known = inner.known_addrs();
    if matches!(
        inner.register(peer_id, handle, outbound),
        Registration::Rejected
    ) {
        return Ok(());
    }
    drop(handshake);
    drop(dialed);
    inner.received_catalog(peer_id, &name, catalog);
    inner.send_held(peer_id, &tx);
    // It proves its GitHub account again on every connection.
    inner.challenge_account(peer_id, conn_id, &tx, None);
    // A shutdown that raced with this handshake missed our close handle.
    if *inner.shutdown.borrow() {
        close.notify_one();
    }

    let writer = inner.clone();
    let writer_close = close.clone();
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if matches!(msg, Message::Chat { .. } | Message::PrivateChat { .. })
                && !writer.with_chat_allowlist(|allowed| allowed(&peer_id))
            {
                continue;
            }
            if write_message(&mut send, &msg).await.is_err() {
                break;
            }
            if matches!(msg, Message::Goodbye) {
                let _ = send.finish();
                // Give older peers time to see the FIN.
                let _ = tokio::time::timeout(Duration::from_millis(200), send.stopped()).await;
                writer_close.notify_one();
                break;
            }
        }
    });
    let _ = tx.send(Message::Peers { addrs: known });
    {
        let mut slots = inner.slots.lock().unwrap();
        if slots.refresh_machine(inner.machine.as_ref()) {
            inner.announce_load(&slots);
        } else {
            inner.announce_load_to(&slots, &peer_id);
        }
    }
    // Requests still waiting for this peer may have been queued on a connection that
    // was replaced: send them again (the peer ignores ones it already has).
    // Queue the replay before a concurrent CancelOnDrop can remove and cancel it.
    inner.pending.lock().unwrap().retain(|_, pending| {
        if pending.peer == peer_id
            && let Some(msg) = &pending.request
        {
            if matches!(msg, Message::TaskRequest { task, .. }
                if (task.exact_effort && !exact_effort)
                    || (task.question_only && !chat_context)
                    || (task.lead.is_some() && !lead_turns)
                    || (task.check_run.is_some() && !check_runs))
            {
                // Closing the reply fails the request rather than running it with
                // different settings after a reconnect to an older version.
                return false;
            }
            if tx.send(msg.clone()).is_ok() {
                pending.rejoining = false;
            }
        }
        true
    });

    let result = async {
        loop {
            let line = tokio::select! {
                line = lines.next_line() => line?,
                stream = conn.accept_bi() => {
                    let Ok((send, recv)) = stream else { break };
                    if chat_context && let Ok(slot) = inner.context_slots.clone().try_acquire_owned() {
                        let inner = inner.clone();
                        tokio::spawn(async move {
                            // No stream error, query, excerpt, or citation goes to any log or event.
                            let _ = tokio::time::timeout(
                                inner.context_serve_timeout,
                                inner.serve_context(peer_id, conn_id, send, recv, slot),
                            ).await;
                        });
                    }
                    continue;
                }
                _ = close.notified() => break,
            };
            let Some(line) = line else { break };
            let message = serde_json::from_str::<Message>(&line)?;
            if inner.controls.is_standby() && !peer_control::accept_in_standby(&message, &tx) {
                continue;
            }
            match message {
                Message::Goodbye => break,
                Message::Chat { from, text } => {
                    let question = crate::standin::peers::question_in(&text).map(str::to_owned);
                    let allowed = inner.with_chat_allowlist(|allowed| {
                        let allowed = allowed(&peer_id);
                        if allowed {
                            let _ = inner.events.send(Event::Chat {
                                from,
                                text,
                                peer: peer_id,
                            });
                        }
                        allowed
                    });
                    if allowed && let Some(question) = question {
                        inner.ask_standin(peer_id, question);
                    }
                }
                Message::PrivateChat { recipients, text } => {
                    if private_chat {
                        inner.receive_private_chat(peer_id, recipients, text);
                    }
                }
                Message::Peers { addrs } => {
                    // Only allowlisted peers are dialed; dial() enforces it.
                    for addr in addrs.into_iter().filter(|a| inner.is_trusted(&a.id)) {
                        let inner = inner.clone();
                        tokio::spawn(async move {
                            let _ = dial(inner, addr).await;
                        });
                    }
                }
                Message::UpgradeRequest { request_id, version } => {
                    inner.receive_upgrade(peer_id, conn_id, request_id, &version, false);
                }
                Message::UpgradeNow { request_id, version } => {
                    inner.receive_upgrade(peer_id, conn_id, request_id, &version, true);
                }
                Message::UpgradePermission { allowed } => {
                    inner.upgrade_permission(peer_id, conn_id, allowed);
                }
                Message::UpgradeStatus { request_id, status } => {
                    inner.upgrade_status(peer_id, request_id, status);
                }
                Message::ControlRequest { request_id, state, now, origin } => {
                    inner.receive_control(peer_id, conn_id, request_id, state, now, origin);
                }
                Message::ControlStatus { request_id, status } => {
                    inner.control_status(peer_id, conn_id, request_id, status);
                }
                Message::ControlPermission { allowed, scope } => {
                    let scope = scope.unwrap_or_default();
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                        && (handle.can_control != allowed || handle.control_scope != scope)
                    {
                        handle.can_control = allowed;
                        handle.control_scope = scope;
                        if !allowed {
                            handle.availability = None;
                            handle.legacy_control = None;
                        }
                        let _ = inner.events.send(Event::PeerBusy { id: peer_id });
                    }
                }
                Message::ControlAvailability { availability } => {
                    inner.control_availability(peer_id, conn_id, availability);
                }
                Message::LimitsRequest { request_id, limits, reset } => {
                    inner.receive_limits(peer_id, conn_id, request_id, limits, reset);
                }
                Message::LimitsStatus { request_id, limits, refused } => {
                    inner.limits_status(peer_id, request_id, limits, refused);
                }
                Message::CapacityProposal { proposal } => {
                    inner.receive_limit_proposal(peer_id, conn_id, *proposal);
                }
                Message::TaskRequest {
                    task_id,
                    task,
                    origin,
                } => {
                    let task = *task;
                    let key = (peer_id, task_id);
                    let Ok(work) = inner.upgrades.work.clone().try_read_owned() else {
                        // A machine stop: a plan step waits for this agent to come back (#1264).
                        let _ = tx.send(Message::TaskResult {
                            task_id,
                            ok: false,
                            output: peer_upgrade::UPGRADING.into(),
                            evidence: None,
                            patch: None,
                            refused: true,
                            stopped: Some(peer_upgrade::UPGRADING.into()),
                            model: None,
                            usage: None,
                        });
                        continue;
                    };
                    let Some(cancel_rx) = inner.begin_serving(conn_id, key, &task, origin.as_ref())
                    else {
                        continue;
                    };
                    let (inner, from) = (inner.clone(), name.clone());
                    let original = task.clone();
                    tokio::spawn(async move {
                        let _work = work;
                        let (result, refused, machine_stop) = inner
                            .serve_task(&peer_id, &from, task_id, task, origin, cancel_rx)
                            .await;
                        let msg = match result {
                            Ok(served) => Message::TaskResult {
                                task_id,
                                ok: served.ok,
                                output: served.output,
                                evidence: Some(Box::new(served.evidence)),
                                patch: served.patch,
                                refused: false,
                                stopped: served.stopped,
                                model: served.model,
                                usage: served.usage,
                            },
                            Err(e) => Message::TaskResult {
                                task_id,
                                ok: false,
                                output: crate::redact::redact(&format!("{e:#}")).0,
                                evidence: None,
                                patch: None,
                                refused,
                                stopped: machine_stop.or_else(|| e.downcast_ref::<crate::github::PushRefused>().map(|e| {
                                    format!("GitHub refused the push ({}) after retries", e.reason)
                                })),
                                model: None,
                                usage: None,
                            },
                        };
                        let sent = {
                            // Queue the real result before another thread sees this task as
                            // finished and closes the connection (e.g. on standby).
                            let peers = inner.peers.lock().unwrap();
                            let sent = peers
                                .get(&peer_id)
                                .is_some_and(|handle| handle.tx.send(msg.clone()).is_ok());
                            inner.finish_serving(key, original, msg.clone());
                            sent
                        };
                        if !sent {
                            inner.deliver(peer_id, msg).await;
                        }
                    });
                }
                Message::ApprovalRequest {
                    task_id,
                    title,
                    text,
                    mut preview,
                    prototype,
                    changes,
                } => {
                    if preview.is_empty() {
                        preview = prototype
                            .into_iter()
                            .map(|(path, text)| {
                                (format!("{}{path}", crate::preview::PROTOTYPE_DIR), text)
                            })
                            .collect();
                    }
                    let ask = ApprovalAsk {
                        title,
                        text,
                        preview,
                        changes,
                    };
                    if inner
                        .add_approval(peer_id, name.clone(), task_id, ask, None)
                        .is_none()
                    {
                        if inner.controls.is_standby() {
                            let _ = tx.send(refused_task(task_id, peer_control::STANDBY.into()));
                            continue;
                        }
                        let msg = Message::TaskResult {
                            task_id,
                            ok: false,
                            output: format!(
                                "{} has too many open approval requests from you",
                                inner.name
                            ),
                            evidence: None,
                            patch: None,
                            refused: true,
                            stopped: None,
                            model: None,
                            usage: None,
                        };
                        let _ = tx.send(msg);
                    }
                }
                Message::TaskCancel { task_id } => {
                    inner.withdraw_approval(&peer_id, task_id);
                    if let Some(task) = inner
                        .served
                        .lock()
                        .unwrap()
                        .running
                        .get_mut(&(peer_id, task_id))
                    {
                        task.stop(TaskStop::Requested);
                    }
                }
                Message::PullRetry { task_id } => {
                    if let Some((_, signal, _)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                    {
                        signal.notify_one();
                    }
                }
                Message::PullPause { task_id, paused } => {
                    let key = (peer_id, task_id);
                    let mut served = inner.served.lock().unwrap();
                    if served.running.contains_key(&key) {
                        served
                            .paused_pulls
                            .entry(key)
                            .or_insert_with(|| watch::Sender::new(false))
                            .send_replace(paused);
                    }
                }
                Message::PullUpdate { task_id } => {
                    if let Some((_, signal, update)) =
                        inner.served.lock().unwrap().pulls.get(&(peer_id, task_id))
                    {
                        update.store(true, Ordering::SeqCst);
                        signal.notify_one();
                    }
                }
                Message::TaskResult {
                    task_id,
                    ok,
                    output,
                    evidence,
                    patch,
                    refused,
                    stopped,
                    model,
                    usage,
                } => {
                    let verified = evidence.as_ref().is_some_and(|e| {
                        e.verify(&peer_id, &output).is_ok()
                            && e.git
                                .as_ref()
                                .and_then(|g| g.patch_sha256.as_deref())
                                .is_none_or(|hash| {
                                    patch
                                        .as_ref()
                                        .is_none_or(|p| sha256_hex(p.as_bytes()) == hash)
                                })
                            // A team run is checked through: every step's evidence.
                            && e.team.as_ref().is_none_or(|run| {
                                crate::runs::verify_team(run, &peer_id.to_string()).is_ok()
                            })
                    });
                    // A peer stopping on purpose says so in its tasks' results first: its
                    // plan steps move at once (#1309).
                    if refused && stopped.as_deref().is_some_and(stopped_on_purpose) {
                        inner
                            .departed
                            .lock()
                            .unwrap()
                            .entry(peer_id)
                            .or_insert_with(|| {
                                let why = format!("{name} stopped on purpose");
                                (name.clone(), Departure { why, removed: false })
                            });
                    }
                    inner.complete_pending(
                        &peer_id,
                        task_id,
                        Ok(Delivered {
                            ok,
                            output,
                            evidence: evidence.map(|e| *e),
                            patch,
                            verified,
                            refused,
                            // A refusal can be a machine stop too (an upgrade, #1264).
                            stopped: stopped
                                .filter(|_| !ok)
                                .map(|why| clean_stop_reason(&why))
                                .filter(|why| !why.is_empty()),
                            // A peer's word, shown as such: a short, single-line name.
                            model: model
                                .map(|m| crate::llm::clean_model(&m))
                                .filter(|m| !m.is_empty()),
                            usage: usage.and_then(Usage::checked),
                        }),
                    );
                }
                Message::TaskProgress { task_id, progress } => {
                    if let Some(task) = inner.pending.lock().unwrap().get(&task_id)
                        && task.peer == peer_id
                        && let Some(tx) = &task.progress
                    {
                        let _ = tx.send(progress);
                    }
                }
                Message::LeadCall {
                    task_id,
                    call_id,
                    method,
                    params,
                } => lead::called(&inner, peer_id, task_id, call_id, method, params, &tx),
                Message::LeadReply {
                    task_id,
                    call_id,
                    result,
                    error,
                } => inner.lead.replied(peer_id, task_id, call_id, result, error),
                Message::Load {
                    running,
                    queued,
                    slots,
                    yours,
                    waiting,
                    paused,
                    machine,
                    queue_limit,
                    room,
                    machine_withheld,
                    folders,
                } => {
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                    {
                        // An agent that reports its folders' tasks always does (#1286).
                        if folders.is_some() && handle.folders != folders {
                            handle.folders = folders;
                            let _ = inner.events.send(Event::PeerBusy { id: peer_id });
                        }
                        let load = Some(PeerLoad {
                            running,
                            queued,
                            slots,
                            yours,
                            waiting,
                            paused,
                            queue_limit,
                            room,
                            machine_withheld,
                        });
                        let machine = machine.and_then(|mut report| {
                            report.id = machine_id(&report.id)?;
                            if let Some(owner) = &mut report.owner {
                                owner.set_by = owner
                                    .set_by
                                    .take()
                                    .filter(|name| crate::profile::name_ok(name));
                            }
                            Some(report)
                        });
                        if handle.load != load || handle.machine != machine {
                            let was = inner.owner_pause(peer_id, handle);
                            if !paused {
                                handle.legacy_control = None;
                            }
                            handle.load = load;
                            handle.machine = machine;
                            inner.notice_owner_pause(peer_id, handle, was);
                            let _ = inner.events.send(Event::PeerBusy { id: peer_id });
                        }
                    }
                }
                Message::Telemetry { machine, samples } => {
                    let current = inner
                        .peers
                        .lock()
                        .unwrap()
                        .get(&peer_id)
                        .is_some_and(|handle| handle.conn_id == conn_id);
                    if current && let Some(machine) = machine_id(&machine) {
                        let now_ms = crate::check_history::now_ms();
                        inner
                            .machine_history
                            .lock()
                            .unwrap()
                            .add(&machine, now_ms, samples);
                        let _ = inner.events.send(Event::PeerBusy { id: peer_id });
                    }
                }
                Message::Shares { shares } => {
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                        && handle.shares != shares
                    {
                        handle.shares = shares;
                        let _ = inner.events.send(Event::PeerShares { id: peer_id });
                    }
                }
                Message::Models { models, offers } => {
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                    {
                        let models = clean_models(models);
                        let offers = crate::models::clean_offers(offers, &handle.capabilities);
                        if handle.models != models || handle.offers != offers {
                            handle.models = models;
                            handle.offers = offers;
                            let _ = inner.events.send(Event::PeerModels { id: peer_id });
                        }
                    }
                }
                Message::Catalog { entries } => {
                    inner.received_catalog(peer_id, &name, entries);
                }
                Message::BundleRequest {
                    request_id,
                    agent,
                    version,
                } => {
                    let (inner, tx) = (inner.clone(), tx.clone());
                    tokio::spawn(async move {
                        let sent = inner.bundle_for(peer_id, agent, version).await;
                        let (bundle, error) = match sent {
                            Ok(bundle) => (Some(Box::new(bundle)), None),
                            Err(why) => (None, Some(why)),
                        };
                        let _ = tx.send(Message::Bundle {
                            request_id,
                            bundle,
                            error,
                        });
                    });
                }
                Message::Bundle {
                    request_id,
                    bundle,
                    error,
                } => {
                    let mut waits = inner.bundles.lock().unwrap();
                    // Only the peer it was asked of answers it.
                    if waits.get(&request_id).is_some_and(|w| w.peer == peer_id)
                        && let Some(wait) = waits.remove(&request_id)
                    {
                        let _ = wait.reply.send(match (bundle, error) {
                            (Some(bundle), _) => Ok(*bundle),
                            (None, why) => Err(why.unwrap_or_else(|| "no bundle came".into())),
                        });
                    }
                }
                Message::Reviews { reviews } => {
                    let reviews = peer_reviews::clean_reviews(reviews);
                    if let Some(handle) = inner.peers.lock().unwrap().get_mut(&peer_id)
                        && handle.conn_id == conn_id
                        && handle.reviews != reviews
                    {
                        handle.reviews = reviews;
                        let _ = inner.events.send(Event::PeerShares { id: peer_id });
                    }
                }
                Message::ReviewRequest { request_id, ask } => {
                    let (inner, tx) = (inner.clone(), tx.clone());
                    tokio::spawn(async move {
                        let answer = inner.review_for(peer_id, *ask).await;
                        let _ = tx.send(Message::ReviewAnswer {
                            request_id,
                            answer: Box::new(answer),
                        });
                    });
                }
                Message::ReviewAnswer { request_id, answer } => {
                    let mut waits = inner.review_waits.lock().unwrap();
                    // Only the peer it was asked of answers it.
                    if waits.get(&request_id).is_some_and(|w| w.peer == peer_id)
                        && let Some(wait) = waits.remove(&request_id)
                    {
                        let _ = wait.reply.send(*answer);
                    }
                }
                Message::ApproveRequest { request_id, ask } => {
                    let (inner, tx) = (inner.clone(), tx.clone());
                    tokio::spawn(async move {
                        let answer = inner.approve_for(peer_id, *ask).await;
                        let _ = tx.send(Message::ApproveAnswer {
                            request_id,
                            answer: Box::new(answer),
                        });
                    });
                }
                Message::ApproveAnswer { request_id, answer } => {
                    let mut waits = inner.approve_waits.lock().unwrap();
                    // Only the peer it was asked of answers it.
                    if waits.get(&request_id).is_some_and(|w| w.peer == peer_id)
                        && let Some(wait) = waits.remove(&request_id)
                    {
                        let _ = wait.reply.send(*answer);
                    }
                }
                Message::AccountChallenge { nonce } => {
                    let (inner, tx) = (inner.clone(), tx.clone());
                    tokio::spawn(async move {
                        let _ = tx.send(inner.prove_account(peer_id, nonce).await);
                    });
                }
                Message::AccountProof {
                    nonce,
                    proof,
                    error,
                } => {
                    let proved = inner
                        .clone()
                        .account_proved(peer_id, conn_id, nonce, proof, error);
                    tokio::spawn(proved);
                }
                Message::Hello { .. } => bail!("unexpected second hello"),
                Message::Unknown => {}
            }
        }
        Ok(())
    }
    .await;

    writer_task.abort();
    conn.close(0u32.into(), b"bye");
    if let Some(reconnected) = inner.unregister(peer_id, conn_id) {
        inner.lead.requester_gone(peer_id);
        tokio::spawn(inner.watch_disconnect(peer_id, conn_id, name, reconnected));
    }
    result
}

fn refused_task(task_id: u64, output: String) -> Message {
    Message::TaskResult {
        task_id,
        ok: false,
        output,
        evidence: None,
        patch: None,
        refused: true,
        stopped: None,
        model: None,
        usage: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_peer(name: &str) -> AgentConfig {
        let mut config = AgentConfig::new(name, SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
    }

    fn grant(name: &str, id: EndpointId, share: &str) -> TrustedPeer {
        TrustedPeer {
            name: name.into(),
            id,
            addrs: Default::default(),
            can_delegate: true,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 10,
            access: Access::ReadOnly,
            shares: vec![share.into()],
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        }
    }

    fn ci_share(ci_checks: &[&str]) -> Share {
        Share {
            name: "app".into(),
            path: PathBuf::from("app"),
            max_access: Access::Full,
            checks: [
                ("fmt", "cargo fmt --check"),
                ("clippy", "cargo clippy -- -D warnings"),
                ("test", "cargo test --locked"),
                ("claims", "python scripts/evidence.py"),
            ]
            .into_iter()
            .map(|(name, command)| (name.to_owned(), command.to_owned()))
            .collect(),
            worktrees: true,
            task_limit: None,
            mcp: BTreeMap::new(),
            team: None,
            team_model: false,
            team_approval: false,
            pull_requests: true,
            pull_request_approval: false,
            pull_request_checks: Vec::new(),
            ci_checks: ci_checks.iter().map(|name| (*name).to_owned()).collect(),
            review_from: Vec::new(),
            merge_without_ci: false,
            skill: None,
        }
    }

    /// Issue #1049: a CI fix in a folder whose pull requests' CI also runs some checks runs
    /// the work's quick checks, and just the tests CI's log names as failing (cargo's and
    /// the claims check's Rust tests through the folder's `cargo test`, Node test files
    /// through `node --test`), not the whole suite. Names that aren't plain test names or
    /// files in the repository are left out. Review rounds, and folders that name no such
    /// checks, run what they did.
    #[test]
    fn a_ci_fix_round_runs_only_the_failing_tests_its_log_names_and_the_quick_checks() {
        let key = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w", key, key, 1);
        signed.checks = ["fmt", "clippy", "claims"]
            .into_iter()
            .map(|name| CheckResult {
                name: name.into(),
                command: format!("run {name}"),
                exit_code: Some(0),
                passed: true,
                fails_without_change: false,
                millis: 1,
                output: String::new(),
                cost: None,
            })
            .collect();
        let share = ci_share(&["claims", "test"]);
        let round = |share: &Share, failed| {
            pull_round_checks(&signed, share, Access::Full, failed, &share.ci_checks).0
        };
        assert_eq!(round(&share, Some("CI / test")), ["fmt", "clippy"]);
        assert_eq!(round(&share, None), ["fmt", "clippy", "claims"]);
        let plain = ci_share(&[]);
        assert_eq!(
            round(&plain, Some("CI / test")),
            ["fmt", "clippy", "claims", "test"]
        );

        let log = concat!(
            "2026-05-01T10:00:00.0Z test shares::tests::keeps_ci_checks ... FAILED\n",
            "\u{1b}[31mtest plan::tests::parses ... FAILED\u{1b}[0m\n",
            "test plan::tests::fine ... ok\n",
            "  TEST FAILED            ui::the_tasks_checks_setting_persists\n",
            "not ok 3 - tests/plan_text.test.cjs\n",
            "\u{2716} tests/menu.test.cjs (12ms)\n",
            "test evil;rm ... FAILED\n",
            "not ok 4 - ../outside.js\n",
            "\u{2716} -r.js\n",
            "test shares::tests::keeps_ci_checks ... FAILED\n",
        );
        assert_eq!(
            failing_tests(log),
            FailingTests {
                cargo: vec![
                    "shares::tests::keeps_ci_checks".into(),
                    "plan::tests::parses".into(),
                    "the_tasks_checks_setting_persists".into(),
                ],
                node: vec![
                    "tests/plan_text.test.cjs".into(),
                    "tests/menu.test.cjs".into()
                ],
            }
        );
        assert_eq!(
            failing_tests_check(log, &share, true).as_deref(),
            Some(concat!(
                "cargo test --locked -- shares::tests::keeps_ci_checks plan::tests::parses ",
                "the_tasks_checks_setting_persists && node --test tests/plan_text.test.cjs ",
                "tests/menu.test.cjs"
            ))
        );
        assert_eq!(failing_tests_check(log, &plain, false), None);
        assert_eq!(
            failing_tests_check("error: could not compile", &share, true),
            None
        );
        let mut bare = ci_share(&["claims"]);
        bare.checks.remove("test");
        assert_eq!(
            failing_tests_check("test a::b ... FAILED", &bare, true).as_deref(),
            Some("cargo test -- a::b")
        );
    }

    /// Issue #1188: a CI fix's round leaves the folder's check named like the failed CI check
    /// to the pull request's CI when CI ran it in less time than this worker's recorded time
    /// for it, even in a folder that names no CI checks: the round runs the quick checks and
    /// the failing tests CI's log names, and says CI verifies the fix. Without either time,
    /// or when the worker is as fast, the round runs the check here as before.
    #[test]
    fn a_ci_fix_round_leaves_the_check_to_ci_when_ci_ran_it_faster_than_this_worker() {
        let key = SecretKey::generate().public();
        let mut signed = Evidence::new(EvidenceKind::Task, "w", key, key, 1);
        signed.checks = ["fmt", "clippy"]
            .into_iter()
            .map(|name| CheckResult {
                name: name.into(),
                command: format!("run {name}"),
                exit_code: Some(0),
                passed: true,
                fails_without_change: false,
                millis: 1,
                output: String::new(),
                cost: None,
            })
            .collect();
        let share = ci_share(&[]);
        let mut check = FailedCheck::named("CI / test");
        check.millis = Some(9 * 60_000);
        let worker = |name: &str, command: &str| {
            assert_eq!((name, command), ("test", "cargo test --locked"));
            Some(30 * 60_000)
        };
        let (ci, faster) = round_ci_checks(&share, &check, worker);
        assert_eq!(ci, ["test"]);
        assert_eq!(
            faster.as_deref(),
            Some("CI ran `test` in 9 min; this worker usually takes 30 min")
        );
        let (run, left) = pull_round_checks(&signed, &share, Access::Full, Some(&check.name), &ci);
        assert_eq!(run, ["fmt", "clippy"]);
        assert_eq!(left, ["test"]);
        assert_eq!(
            ci_verifies_note(&left, faster.as_deref()).as_deref(),
            Some(concat!(
                "CI verifies the fix: it runs `test` on the new head, which this round left to ",
                "it (CI ran `test` in 9 min; this worker usually takes 30 min)."
            ))
        );
        let log = "test peer_cards_show_the_sign_in_service ... FAILED";
        assert_eq!(
            failing_tests_check(log, &share, !left.is_empty()).as_deref(),
            Some("cargo test --locked -- peer_cards_show_the_sign_in_service")
        );

        let runs_here = (Vec::<String>::new(), None);
        check.millis = Some(30 * 60_000);
        assert_eq!(round_ci_checks(&share, &check, worker), runs_here);
        check.millis = None;
        assert_eq!(round_ci_checks(&share, &check, worker), runs_here);
        check.millis = Some(1);
        assert_eq!(round_ci_checks(&share, &check, |_, _| None), runs_here);
        let (run, left) = pull_round_checks(&signed, &share, Access::Full, Some("CI / test"), &[]);
        assert_eq!(run, ["fmt", "clippy", "test"]);
        assert!(left.is_empty());
        assert_eq!(ci_verifies_note(&left, None), None);
    }

    /// Issue #1188: when every test CI's log names is in a file the pull request adds or
    /// changes, or the log names a symbol its diff adds, a CI fix's round doesn't run the
    /// failing tests or the check named like the failed one without its change. Otherwise it
    /// runs them once without the change, stopped at twice the check's recorded time here (at
    /// least 5 minutes), not the round's check timeout.
    #[tokio::test]
    async fn a_failure_in_tests_the_pull_request_changed_skips_the_run_without_the_change() {
        let files = [
            "src/shares.rs".to_owned(),
            "tests/peer-service.test.cjs".to_owned(),
            "ui/app.js".to_owned(),
        ];
        let sources = ["#[test]\nfn keeps_ci_checks() {}\n".to_owned()];
        let in_files = "the failing tests are in files the pull request adds or changes";
        assert_eq!(
            plainly_caused(
                "test shares::tests::keeps_ci_checks ... FAILED",
                &files,
                "",
                &sources
            )
            .as_deref(),
            Some(in_files)
        );
        assert_eq!(
            plainly_caused("not ok 1 - tests/peer-service.test.cjs", &files, "", &[]).as_deref(),
            Some(in_files)
        );
        let added = "function peerUpgradeWaitText(peer) {\n  return peer.text;\n}";
        let log = concat!(
            "test peer_cards_show_the_sign_in_service ... FAILED\n",
            "ReferenceError: peerUpgradeWaitText is not defined\n",
        );
        assert_eq!(
            plainly_caused(log, &files, added, &[]).as_deref(),
            Some("CI's log names `peerUpgradeWaitText`, which the pull request adds")
        );
        let elsewhere = "test peer_cards ... FAILED\nReferenceError: shownText is not defined";
        assert_eq!(plainly_caused(elsewhere, &files, added, &sources), None);
        assert_eq!(
            plainly_caused("not ok 1 - tests/menu.test.cjs", &files, added, &sources),
            None
        );
        assert_eq!(
            plainly_caused("error: could not compile", &files, added, &sources),
            None
        );

        let share = ci_share(&[]);
        let mut comparisons = CheckComparisons::default();
        let mut baseline = CheckBaseline {
            share: &share,
            start: Some(("0123abc", Path::new(""))),
            defer_to_ci: false,
            comparisons: &mut comparisons,
            caused: Some((
                vec![FAILING_TESTS.to_owned(), "test".to_owned()],
                in_files.to_owned(),
            )),
            limit_from_history: true,
        };
        let ran = AtomicBool::new(false);
        let worktrees = tempfile::tempdir().unwrap();
        for name in [FAILING_TESTS, "test"] {
            let comparison = baseline
                .compare(worktrees.path(), name, "cargo test", CHECK_TIMEOUT, |_| {
                    ran.store(true, Ordering::SeqCst);
                })
                .await;
            assert!(!comparison.fails_without_change);
            assert_eq!(
                comparison.note,
                format!("{name} wasn't run without the change: {in_files}")
            );
        }
        assert!(
            !ran.load(Ordering::SeqCst),
            "nothing ran without the change"
        );

        let timeout = Duration::from_secs(30 * 60);
        assert_eq!(
            baseline_limit(Some(10 * 60_000), timeout),
            Duration::from_secs(20 * 60)
        );
        assert_eq!(baseline_limit(Some(1_000), timeout), BASELINE_MIN);
        assert_eq!(baseline_limit(Some(40 * 60_000), timeout), timeout);
        assert_eq!(baseline_limit(None, timeout), timeout);
    }

    /// Issue #1301: a CI fix reads which tests a `cargo test` check failed only from output
    /// that accounts for every failure it reports, and counts a test CI didn't name as passed
    /// in CI only when CI's log shows its run went through all its tests.
    #[test]
    fn a_ci_fix_reads_local_test_failures_and_whether_ci_ran_every_test() {
        let lib = concat!(
            "test tests::steady ... ok\n",
            "test tests::flaky ... FAILED\n\n",
            "failures:\n\n---- tests::flaky stdout ----\nassertion failed\n\n",
            "failures:\n    tests::flaky\n\n",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; ",
            "finished in 0.04s\n\n",
        );
        let api = concat!(
            "failures:\n    calls_back\n    times_out\n\n",
            "test result: FAILED. 3 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; ",
            "finished in 1.20s\n\n",
        );
        let stopped = format!("{lib}error: test failed, to rerun pass `--lib`\n");
        assert_eq!(
            cargo_test_failures(&stopped),
            Some(vec!["tests::flaky".to_owned()])
        );
        let all = format!("{lib}{api}error: 2 targets failed:\n    `--lib`\n    `--test api`\n");
        assert_eq!(
            cargo_test_failures(&all),
            Some(vec![
                "tests::flaky".to_owned(),
                "calls_back".to_owned(),
                "times_out".to_owned(),
            ])
        );
        // Cut before the first target's failures, or before part of a list: unknown.
        let cut = format!("{api}error: 2 targets failed:\n    `--lib`\n    `--test api`\n");
        assert_eq!(cargo_test_failures(&cut), None);
        let short = stopped.replace("1 failed", "2 failed");
        assert_eq!(cargo_test_failures(&short), None);
        let build = "error[E0425]: cannot find value `x` in this scope\nerror: could not compile";
        assert_eq!(cargo_test_failures(build), None);

        for log in [
            "FAIL: 40/41 claims proven, 998/1000 tests passed. Report: target/evidence/report.md",
            "     Summary [  12.000s] 1000 tests run: 998 passed, 2 failed, 0 skipped",
            "error: 2 targets failed:",
        ] {
            assert!(ci_ran_every_test(log), "{log}");
        }
        for log in [
            "     Summary [  12.000s] 10/1000 tests run: 9 passed, 1 failed, 0 skipped",
            "error: test failed, to rerun pass `--test api`",
            "FAIL: 0/41 claims proven, 0/0 tests passed.",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored",
        ] {
            assert!(!ci_ran_every_test(log), "{log}");
        }
    }

    /// Issue #1049: the worker leaves to the pull request's CI only the checks the boss
    /// left there that its folder names as run by that CI, in work for a pull request; it
    /// runs any other the boss named, like the step's own checks.
    #[test]
    fn the_worker_leaves_only_its_folders_ci_checks_to_ci_in_work_for_a_pull_request() {
        let mut task =
            LlmTask::new(Provider::Copilot, "Do it").with_checks(vec!["fmt".into()], None);
        task.left_to_ci = vec!["claims".into(), "clippy".into(), "fmt".into()];
        task.for_pull_request = true;
        let share = ci_share(&["claims"]);
        let (left, run) = checks_to_run(&task, &share, true);
        assert_eq!(left, ["claims"]);
        assert_eq!(run, ["fmt", "clippy"]);
        let (left, run) = checks_to_run(&task, &share, false);
        assert!(left.is_empty());
        assert_eq!(run, ["fmt", "claims", "clippy"]);
        task.for_pull_request = false;
        assert!(checks_to_run(&task, &share, true).0.is_empty());
    }

    #[tokio::test]
    async fn peers_report_check_pressure_even_without_a_task_change() {
        let home = tempfile::tempdir().unwrap();
        let mut boss = local_peer("boss");
        let mut worker = local_peer("worker");
        worker.machine_home = Some(home.path().to_path_buf());
        boss.trust
            .allow(grant("worker", worker.secret_key.public(), DATA_SHARE));
        worker
            .trust
            .allow(grant("boss", boss.secret_key.public(), DATA_SHARE));
        let (worker, _we) = Agent::bind(worker).await.unwrap();
        let (boss, _be) = Agent::bind(boss).await.unwrap();
        boss.connect(worker.addr()).await.unwrap();

        let view = &boss;
        let wait_for = |running, waiting| async move {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if view.peers().iter().any(|peer| {
                        peer.machine.as_ref().is_some_and(|m| {
                            m.tasks_running == 0
                                && m.checks_running == running
                                && m.checks_waiting == waiting
                        })
                    }) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the machine report reflects the check queue");
        };
        wait_for(0, 0).await;
        let slots = crate::check_slots::CheckSlots {
            home: home.path().to_path_buf(),
            limit: std::num::NonZeroUsize::MIN,
            quick_secs: 0,
            gauge: None,
        };
        let check = slots.acquire(|_| panic!("the slot is free")).await.unwrap();
        let mut waiting = Box::pin(slots.acquire(|wait| {
            assert_eq!(wait, crate::check_slots::SlotWait::Queue(1));
        }));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        wait_for(1, 1).await;
        drop(waiting);
        wait_for(1, 0).await;
        drop(check);
        wait_for(0, 0).await;
        boss.shutdown().await;
        worker.shutdown().await;
    }

    /// A machine whose memory is under its floor: 1.4 GiB of 16 GiB available.
    fn short_of_memory(home: &Path) -> (crate::resources::fake::Fake, Machine) {
        use crate::resources::fake::{Fake, GIB, tenths};
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| r.memory = (16 * GIB, tenths(14)));
        (fake, Machine::open(home).unwrap().with_gauge(gauge))
    }

    fn queued(slots: &mut Slots, id: TaskId) -> oneshot::Receiver<()> {
        let (ready, started) = oneshot::channel();
        slots.queue.push_back(WaitingTask {
            id,
            folder: None,
            ready,
        });
        started
    }

    /// Issue #1107: an agent runs as many tasks at once as its owner's `--tasks` says, and
    /// its load report carries them with its `--queue`, so the boss's card says "1/3 busy ·
    /// 2 of 10 queued"; without them it keeps the defaults.
    #[test]
    fn slots_run_the_owners_tasks_at_once_and_report_its_queue_limit() {
        let shares = ShareStore::default();
        let peer = SecretKey::generate().public();
        let mut slots = Slots::default();
        assert_eq!((slots.task_slots(), slots.queue_limit()), (2, 10));
        let limits = ResourceLimits {
            tasks: Some(3),
            queue: Some(4),
            ..ResourceLimits::default()
        };
        assert!(slots.set_limits(&limits));
        assert!(!slots.set_limits(&limits), "unchanged");
        let mut started: Vec<_> = (1..=5).map(|n| queued(&mut slots, (peer, n))).collect();
        slots.fill(&shares, None);
        let ran: Vec<bool> = started.iter_mut().map(|t| t.try_recv().is_ok()).collect();
        assert_eq!(ran, [true, true, true, false, false]);
        let Message::Load {
            running,
            queued,
            slots: reported,
            queue_limit,
            ..
        } = slots.load_for(&peer, true, false)
        else {
            panic!("a load report");
        };
        assert_eq!((running, queued, reported, queue_limit), (3, 2, 3, Some(4)));
        let Message::Load { queue_limit, .. } = slots.load_for(&peer, false, false) else {
            panic!("a load report");
        };
        assert_eq!(
            queue_limit, None,
            "an agent that serves no tasks has no queue"
        );

        // Fewer at once: running tasks finish, and no more start until under the new number.
        slots.set_limits(&ResourceLimits {
            tasks: Some(1),
            ..ResourceLimits::default()
        });
        slots.holding.remove(&(peer, 1));
        slots.fill(&shares, None);
        assert!(started[3].try_recv().is_err());
    }

    /// Issue #1286: an agent's load report tells each peer, for each folder that peer may
    /// use, how many editing tasks run in it or wait for it, and how many are the peer's.
    #[test]
    fn an_agent_reports_each_folders_tasks_and_how_many_are_the_peers() {
        use crate::protocol::FolderTasks;
        let boss = SecretKey::generate().public();
        let other = SecretKey::generate().public();
        let mut slots = Slots::default();
        let held = |folder: Option<&str>| HeldTask {
            folder: folder.map(str::to_owned),
            _machine: None,
        };
        slots.holding.insert((other, 1), held(Some("proofkin")));
        slots.holding.insert((boss, 2), held(None));
        let (ready, _started) = oneshot::channel();
        slots.queue.push_back(WaitingTask {
            id: (boss, 3),
            folder: Some("proofkin".into()),
            ready,
        });
        let folders = slots.folder_tasks(&["proofkin".into(), "docs".into()], &boss);
        assert_eq!(
            folders["proofkin"],
            FolderTasks {
                running: 1,
                queued: 1,
                yours: 1,
            }
        );
        assert_eq!(folders["docs"], FolderTasks::default());
        let theirs = slots.folder_tasks(&["proofkin".into()], &other);
        assert_eq!(theirs["proofkin"].yours, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_queued_task_waits_for_memory_saying_why_and_starts_when_it_clears() {
        let home = tempfile::tempdir().unwrap();
        let (fake, machine) = short_of_memory(home.path());
        let shares = ShareStore::default();
        let mut slots = Slots::default();
        let id = (SecretKey::generate().public(), 1);
        let mut started = queued(&mut slots, id);

        slots.fill(&shares, Some(&machine));
        assert!(slots.holding.is_empty());
        assert!(started.try_recv().is_err());
        assert_eq!(
            slots.queue_reports(&shares, "worker"),
            [(
                id,
                "waiting for memory: 1.4 GiB available, the floor is 2 GiB (next in line)"
                    .to_owned()
            )]
        );
        assert!(!slots.hold_changed(Some(&machine)));

        fake.set(|r| r.memory.1 = 8 << 30);
        tokio::time::advance(Duration::from_secs(30)).await;
        assert!(slots.hold_changed(Some(&machine)), "the agent looks again");
        slots.fill(&shares, Some(&machine));
        assert!(slots.holding.contains_key(&id));
        assert!(started.try_recv().is_ok());
        assert_eq!(slots.held, None);
    }

    #[tokio::test(start_paused = true)]
    async fn waits_outside_a_slot_are_not_held_back_by_resources() {
        let home = tempfile::tempdir().unwrap();
        let (_fake, machine) = short_of_memory(home.path());
        let shares = ShareStore::default();
        let mut slots = Slots::default();
        let peer = SecretKey::generate().public();
        // A pull request step waiting for GitHub, a sign-off and a team's wait.
        slots.waiting.insert((peer, 1), WaitKind::Github);
        slots.waiting.insert((peer, 2), WaitKind::Owner);
        slots.waiting.insert((peer, 3), WaitKind::Team);
        slots.fill(&shares, Some(&machine));
        assert_eq!(
            slots.held, None,
            "they hold no slot, so nothing holds them back"
        );
        assert!(!slots.hold_changed(Some(&machine)));

        // A task that needs a slot waits; the waits outside keep waiting only for their own.
        let mut started = queued(&mut slots, (peer, 4));
        slots.fill(&shares, Some(&machine));
        assert!(started.try_recv().is_err());
        assert!(slots.held.is_some());
        let Message::Load { waiting, .. } = slots.load_for(&peer, true, false) else {
            panic!("a load report");
        };
        assert_eq!((waiting.github, waiting.owner, waiting.team), (1, 1, 1));
        assert_eq!(slots.queue_reports(&shares, "worker").len(), 1);
    }

    /// Issue #1214: a peer this machine's readings are withheld from gets the slots and queue
    /// limit the owner's own peers get, and whether there's room, without the machine. There's
    /// none while paused, with its slots taken or with the machine short of memory.
    #[tokio::test(start_paused = true)]
    async fn a_load_without_the_machine_says_its_slots_and_whether_there_is_room() {
        use crate::resources::fake::{Fake, GIB, tenths};
        let home = tempfile::tempdir().unwrap();
        let (fake, gauge) = Fake::gauge();
        fake.set(|r| r.memory = (16 * GIB, 8 * GIB));
        let machine = Machine::open(home.path()).unwrap().with_gauge(gauge);
        let shares = ShareStore::default();
        let peer = SecretKey::generate().public();
        let mut slots = Slots::default();
        slots.refresh_machine(Some(&machine));
        assert!(slots.machine.is_some());
        let Message::Load {
            slots: reported,
            queue_limit,
            machine: sent,
            room,
            machine_withheld,
            ..
        } = slots.load_without_machine(&peer, true, false)
        else {
            panic!("a load report");
        };
        assert_eq!(
            (reported, queue_limit, sent, room, machine_withheld),
            (2, Some(10), None, Some(true), true)
        );
        let room = |slots: &Slots, paused| match slots.load_without_machine(&peer, true, paused) {
            Message::Load { room, .. } => room,
            _ => None,
        };
        assert_eq!(room(&slots, true), Some(false), "paused");
        let _started: Vec<_> = (1..=2).map(|n| queued(&mut slots, (peer, n))).collect();
        slots.fill(&shares, Some(&machine));
        assert_eq!(slots.holding.len(), 2);
        assert_eq!(room(&slots, false), Some(false), "its slots are taken");
        slots.holding.clear();
        assert_eq!(room(&slots, false), Some(true));
        fake.set(|r| r.memory.1 = tenths(14));
        tokio::time::advance(Duration::from_secs(30)).await;
        slots.refresh_machine(Some(&machine));
        assert_eq!(room(&slots, false), Some(false), "short of memory");
        // The owner's own peers get the machine itself.
        let Message::Load {
            machine: sent,
            room,
            machine_withheld,
            ..
        } = slots.load_for(&peer, true, false)
        else {
            panic!("a load report");
        };
        assert!(sent.is_some_and(|m| m.under_floor().is_some()));
        assert_eq!((room, machine_withheld), (None, false));
    }

    #[test]
    fn a_queued_task_waits_for_the_machines_task_budget_shared_with_another_agent() {
        let home = tempfile::tempdir().unwrap();
        let budget = ResourceLimits {
            machine_tasks: Some(3),
            ..ResourceLimits::default()
        };
        let (mine, other) = (
            Machine::open(home.path()).unwrap(),
            Machine::open(home.path()).unwrap(),
        );
        mine.set_limits(budget);
        other.set_limits(budget);
        let shares = ShareStore::default();
        let peer = SecretKey::generate().public();
        let (mut a, mut b) = (Slots::default(), Slots::default());
        let mut started_on_a: Vec<_> = (1..=2).map(|n| queued(&mut a, (peer, n))).collect();
        a.fill(&shares, Some(&mine));
        assert!(started_on_a.iter_mut().all(|task| task.try_recv().is_ok()));

        let mut third = queued(&mut b, (peer, 3));
        let mut fourth = queued(&mut b, (peer, 4));
        b.fill(&shares, Some(&other));
        assert!(third.try_recv().is_ok());
        assert!(fourth.try_recv().is_err(), "this agent has a slot free");
        assert_eq!(
            b.queue_reports(&shares, "worker"),
            [(
                (peer, 4),
                "waiting for a free slot on this machine: 3 of 3 in use (next in line)".to_owned()
            )]
        );
        assert!(!b.hold_changed(Some(&other)));

        // A task finishes on the other agent.
        a.holding.remove(&(peer, 1));
        assert!(b.hold_changed(Some(&other)), "the agent looks again");
        b.fill(&shares, Some(&other));
        assert!(fourth.try_recv().is_ok());
        assert_eq!(b.held, None);
    }

    async fn assert_context_revocation(
        share: &str,
        revoke: impl FnOnce(&crate::profile::Profile, EndpointId, EndpointId),
    ) {
        let home = tempfile::tempdir().unwrap();
        let profile =
            crate::profile::Profile::open_in(&home.path().join("profiles"), "source").unwrap();
        let mut source = local_peer("source");
        let mut boss = local_peer("boss");
        let requester = boss.secret_key.public();
        let responder = SecretKey::generate().public();
        (_, source.trust) = profile
            .update_trust(|trust| {
                trust.allow(grant("boss", requester, share));
                trust.allow(grant("responder", responder, share));
                Ok(())
            })
            .unwrap();
        boss.trust
            .allow(grant("source", source.secret_key.public(), share));
        let folder = if share == DATA_SHARE {
            profile.data_folder()
        } else {
            home.path().join(share)
        };
        let notes = folder.join("chat-context");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(notes.join("flight.txt"), "Osprey release notes").unwrap();
        (_, source.shares) = profile
            .update_shares(|shares| {
                if share != DATA_SHARE {
                    shares.add(share, &folder, Access::ReadOnly)?;
                }
                Ok(())
            })
            .unwrap();
        source.chat_context_profile = Some(profile.clone());
        // The reply is deliberately paused for a profile edit, not a test of the wire timeout.
        let deadline = Duration::from_secs(300);
        let (source, _events) = Agent::bind_accepting(source, None, deadline).await.unwrap();
        let (boss, _events) = Agent::bind(boss).await.unwrap();
        boss.connect(source.addr()).await.unwrap();
        let conn = tokio::time::timeout(deadline, async {
            loop {
                let conn = boss
                    .inner
                    .peers
                    .lock()
                    .unwrap()
                    .get(&source.id())
                    .and_then(|peer| peer.context_conn.clone());
                if let Some(conn) = conn {
                    break conn;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::timeout(deadline, async {
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            context::send_frame(&mut send, &Some(responder))
                .await
                .unwrap();
            assert!(context::read_frame::<bool>(&mut recv).await.unwrap());

            let (searched, found) = oneshot::channel();
            let (resume, release) = oneshot::channel();
            *source.inner.context_before_release.lock().unwrap() =
                Some(ContextReleasePause { searched, release });
            let query = context::Query::new("Osprey").unwrap();
            context::send_frame(&mut send, &query).await.unwrap();
            assert_eq!(found.await.unwrap(), 1, "ready to send a matching excerpt");

            revoke(&profile, requester, responder);
            assert!(source.trusted().get(&requester).unwrap().can_delegate);
            assert!(source.trusted().get(&responder).unwrap().can_delegate);
            assert!(source.shares().get(share).is_some());
            resume.send(()).unwrap();
            let hits: Vec<context::Hit> = context::read_frame(&mut recv).await.unwrap();
            assert!(
                hits.is_empty(),
                "no excerpt leaves the source after the edit"
            );
        })
        .await
        .unwrap();
        boss.shutdown().await;
        source.shutdown().await;
    }

    fn revoke_context_grant(profile: &crate::profile::Profile, id: EndpointId) {
        profile
            .update_trust(|trust| {
                let mut peer = trust.get(&id).unwrap().clone();
                peer.can_delegate = false;
                trust.allow(peer);
                Ok(())
            })
            .unwrap();
    }

    #[tokio::test]
    async fn chat_context_stops_release_when_the_requesters_saved_grant_is_revoked() {
        assert_context_revocation("notes", |profile, requester, _| {
            revoke_context_grant(profile, requester);
        })
        .await;
    }

    #[tokio::test]
    async fn chat_context_stops_release_when_the_responders_saved_grant_is_revoked() {
        assert_context_revocation("notes", |profile, _, responder| {
            revoke_context_grant(profile, responder);
        })
        .await;
    }

    #[tokio::test]
    async fn chat_context_stops_release_when_its_saved_share_is_removed() {
        assert_context_revocation("notes", |profile, _, _| {
            profile
                .update_shares(|shares| shares.remove("notes"))
                .unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn chat_context_stops_release_when_a_saved_grant_file_cannot_be_read() {
        for allowlist in [true, false] {
            assert_context_revocation(DATA_SHARE, |profile, _, _| {
                let path = if allowlist {
                    profile.trust_path()
                } else {
                    profile.shares_path()
                };
                std::fs::remove_file(&path).unwrap();
                std::fs::create_dir(&path).unwrap();
            })
            .await;
        }
    }

    #[tokio::test]
    async fn removing_a_connected_peer_from_the_saved_allowlist_stops_chat_both_ways() {
        let home = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(home.path(), "alice").unwrap();
        let mut alice = local_peer("alice");
        let mut bob = local_peer("bob");
        let alice_id = alice.secret_key.public();
        let bob_id = bob.secret_key.public();
        (_, alice.trust) = profile
            .update_trust(|trust| {
                trust.allow(grant("bob", bob_id, DATA_SHARE));
                Ok(())
            })
            .unwrap();
        alice.chat_context_profile = Some(profile.clone());
        alice.private_chat = true;
        bob.private_chat = true;
        bob.trust.allow(grant("alice", alice_id, DATA_SHARE));
        let (alice, mut alice_events) = Agent::bind(alice).await.unwrap();
        let (bob, mut bob_events) = Agent::bind(bob).await.unwrap();
        bob.connect(alice.addr()).await.unwrap();
        let deadline = Duration::from_secs(10);
        tokio::time::timeout(deadline, async {
            while !alice.private_chat_peers().contains(&bob_id)
                || !bob.private_chat_peers().contains(&alice_id)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        profile
            .update_trust(|trust| {
                assert!(trust.remove("bob"));
                Ok(())
            })
            .unwrap();
        assert!(
            alice.trusted().get(&bob_id).is_some(),
            "live allowlist is unchanged"
        );
        assert!(!alice.private_chat_peers().contains(&bob_id));
        assert_eq!(alice.broadcast("outgoing public"), 0);
        let error = alice
            .send_private_chat(vec![bob_id], "outgoing private".into())
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "A selected recipient is not on the allowlist."
        );
        assert_eq!(bob.broadcast("incoming public"), 1);
        bob.send_private_chat(vec![alice_id], "incoming private".into())
            .unwrap();

        // A load message on the same connection proves the reader passed the chat messages.
        for (sender, recipient, events) in [
            (&alice, &bob, &mut bob_events),
            (&bob, &alice, &mut alice_events),
        ] {
            let peer_id = sender.id();
            sender
                .inner
                .peers
                .lock()
                .unwrap()
                .get(&recipient.id())
                .unwrap()
                .tx
                .send(Message::Load {
                    running: 0,
                    queued: 0,
                    slots: 1,
                    yours: 0,
                    waiting: WaitCounts::default(),
                    paused: false,
                    machine: None,
                    queue_limit: None,
                    room: None,
                    machine_withheld: false,
                    folders: None,
                })
                .unwrap();
            tokio::time::timeout(deadline, async {
                loop {
                    match events.recv().await.unwrap() {
                        Event::PeerBusy { id } if id == peer_id => break,
                        event @ (Event::Chat { .. } | Event::PrivateChat(_)) => {
                            panic!("chat after removal: {event:?}")
                        }
                        _ => {}
                    }
                }
            })
            .await
            .unwrap();
        }
        alice.shutdown().await;
        bob.shutdown().await;
    }

    #[tokio::test]
    async fn a_peer_removed_from_the_saved_allowlist_gets_no_questions_or_lookups() {
        let home = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(home.path(), "alice").unwrap();
        let bob_profile = crate::profile::Profile::open_in(home.path(), "bob").unwrap();
        let mut alice = local_peer("alice");
        let mut bob = local_peer("bob");
        let alice_id = alice.secret_key.public();
        let bob_id = bob.secret_key.public();
        (_, alice.trust) = profile
            .update_trust(|trust| {
                trust.allow(grant("bob", bob_id, DATA_SHARE));
                Ok(())
            })
            .unwrap();
        alice.chat_context_profile = Some(profile.clone());
        // Bob shares a note Alice's lookup finds while he is on her allowlist.
        (_, bob.trust) = bob_profile
            .update_trust(|trust| {
                trust.allow(grant("alice", alice_id, DATA_SHARE));
                Ok(())
            })
            .unwrap();
        let notes = bob_profile.data_folder().join("chat-context");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(notes.join("flight.txt"), "Osprey release notes").unwrap();
        (_, bob.shares) = bob_profile.update_shares(|_| Ok(())).unwrap();
        bob.chat_context_profile = Some(bob_profile);
        let (alice, _alice_events) = Agent::bind(alice).await.unwrap();
        let (bob, _bob_events) = Agent::bind(bob).await.unwrap();
        bob.connect(alice.addr()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !alice.chat_context_peers().contains(&bob_id) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(alice.chat_context_sources(Some(bob_id)), [bob_id]);
        assert_eq!(
            alice.lookup_chat_context("Osprey", None, None).await.len(),
            1,
            "bob's note is found while he is allowlisted"
        );

        profile
            .update_trust(|trust| {
                assert!(trust.remove("bob"));
                Ok(())
            })
            .unwrap();
        assert!(
            alice.trusted().get(&bob_id).is_some(),
            "live allowlist is unchanged"
        );
        assert!(
            !alice.chat_context_peers().contains(&bob_id),
            "not offered to answer questions"
        );
        assert!(
            alice.chat_context_sources(None).is_empty(),
            "not previewed as a context source"
        );
        assert!(
            alice.chat_context_routes(Some(bob_id), None).is_none(),
            "no route to it as a responder"
        );
        assert!(
            alice
                .lookup_chat_context("Osprey", None, None)
                .await
                .is_empty(),
            "no lookup goes to it"
        );
        let mut question = LlmTask::new(Provider::Copilot, "What changed in Osprey?");
        question.question_only = true;
        let Err(error) = alice.send_task(bob_id, question, None) else {
            panic!("a question went to a peer removed from the saved allowlist");
        };
        assert_eq!(
            error.to_string(),
            "That responder is unavailable. Context is unavailable."
        );
        alice.shutdown().await;
        bob.shutdown().await;
    }

    fn register_task_peer(
        agent: &Agent,
        peer: EndpointId,
        conn_id: u64,
    ) -> (Registration, mpsc::UnboundedReceiver<Message>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let outcome = agent.inner.register(
            peer,
            PeerHandle {
                conn_id,
                name: "peer".into(),
                version: None,
                can_upgrade: false,
                advertised_upgrade: false,
                can_control: false,
                advertised_control: false,
                control_scope: Default::default(),
                advertised_scope: Default::default(),
                availability: None,
                legacy_control: None,
                sent_availability: None,
                sent_withheld_load: None,
                folders: None,
                standby_goodbye: false,
                addr: EndpointAddr::new(peer),
                capabilities: vec![Provider::Copilot],
                shares: Vec::new(),
                owner: None,
                role: None,
                agent: None,
                load: None,
                machine: None,
                models: Default::default(),
                offers: Default::default(),
                private_chat: false,
                exact_effort: false,
                chat_workiq: false,
                lead_turns: false,
                check_runs: false,
                reviews: Vec::new(),
                context_conn: None,
                tx,
                close: Arc::new(Notify::new()),
            },
            agent.id() < peer,
        );
        (outcome, rx)
    }

    #[tokio::test]
    async fn an_old_disconnect_cannot_report_or_expire_a_newer_disconnect() {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let boss = SecretKey::generate().public();
        let register = |conn_id| register_task_peer(&worker, boss, conn_id).0;

        assert!(matches!(register(1), Registration::New));
        let key = (boss, 147);
        let task = LlmTask::new(Provider::Copilot, "still working");
        let mut stop = inner.begin_serving(1, key, &task, None).unwrap();

        assert!(inner.unregister(boss, 1).is_some());
        assert!(inner.report_disconnected(boss, 1, "boss"));
        assert!(matches!(register(2), Registration::New));
        assert!(matches!(register(3), Registration::Replaced));
        assert!(inner.begin_serving(3, key, &task, None).is_none());
        assert!(
            inner.unregister(boss, 2).is_none(),
            "late exit of the replaced reader"
        );
        assert!(inner.unregister(boss, 3).is_some());
        assert!(matches!(register(4), Registration::New));
        assert!(inner.unregister(boss, 4).is_some());

        // Two earlier timers resume while the latest outage is still in its grace.
        assert!(!inner.report_disconnected(boss, 3, "boss"));
        inner.expire_disconnect(boss, 1, false);
        assert!(matches!(
            stop.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(inner.report_disconnected(boss, 4, "boss"));
        inner.expire_disconnect(boss, 4, false);
        assert!(matches!(stop.try_recv(), Ok(TaskStop::RequesterGone)));
        assert!(matches!(register(5), Registration::New));
        assert!(
            inner.begin_serving(5, key, &task, None).is_none(),
            "still stopping"
        );
    }

    #[tokio::test]
    async fn a_replaced_connection_cannot_renew_a_plan_step() {
        let replay_grace = Duration::from_secs(2);
        let mut config = local_peer("worker");
        config.step_replay_grace = replay_grace;
        let (worker, _events) = Agent::bind(config).await.unwrap();
        let boss = SecretKey::generate().public();
        let (_, _messages) = register_task_peer(&worker, boss, 1);
        let key = (boss, 147);
        let task = LlmTask::new(Provider::Copilot, "still working");
        let origin = Origin {
            run: None,
            plan: None,
            step: Some("work".into()),
            task: None,
        };
        let inner = &worker.inner;
        let stop = inner.begin_serving(1, key, &task, Some(&origin)).unwrap();

        tokio::time::pause();
        let reconnected = tokio::time::Instant::now();
        let (registration, _messages) = register_task_peer(&worker, boss, 2);
        assert!(matches!(registration, Registration::Replaced));
        assert!(inner.begin_serving(1, key, &task, Some(&origin)).is_none());
        let reason = tokio::time::timeout(replay_grace + Duration::from_secs(1), stop)
            .await
            .expect("a step the current requester did not replay stops");
        assert!(matches!(reason, Ok(TaskStop::NotReplayed)));
        assert!(reconnected.elapsed() >= replay_grace);
    }

    #[tokio::test]
    async fn only_plan_steps_get_the_longer_awake_reconnect_grace() {
        let task_grace = Duration::from_secs(3);
        let step_task_grace = Duration::from_secs(8);
        let mut config = local_peer("boss");
        config.task_grace = task_grace;
        config.step_task_grace = step_task_grace;
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let peer = SecretKey::generate().public();
        let (_, _requests) = register_task_peer(&boss, peer, 1);
        let task = LlmTask::new(Provider::Copilot, "pending");
        let mut ordinary = boss
            .send_task(
                peer,
                task.clone(),
                Some(Origin {
                    task: Some(1),
                    ..Origin::default()
                }),
            )
            .unwrap();
        let mut step = boss
            .send_task(
                peer,
                task.clone(),
                Some(Origin {
                    step: Some("work".into()),
                    ..Origin::default()
                }),
            )
            .unwrap();

        tokio::time::pause();
        let mut rejoined = boss.rejoin_task(
            SecretKey::generate().public(),
            147,
            task,
            Some(Origin {
                run: None,
                plan: None,
                step: Some("resumed".into()),
                task: None,
            }),
        );
        let disconnected = tokio::time::Instant::now();
        let reconnected = boss.inner.unregister(peer, 1).unwrap();
        tokio::spawn(
            boss.inner
                .clone()
                .watch_disconnect(peer, 1, "worker".into(), reconnected),
        );

        let error = tokio::time::timeout(task_grace + Duration::from_secs(1), &mut ordinary.reply)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error, "peer disconnected before returning a result");
        assert!(disconnected.elapsed() >= task_grace);
        let reconnecting = step.progress.try_recv().unwrap();
        assert_eq!(reconnecting.phase, Phase::Reconnecting);
        assert_eq!(
            reconnecting.text,
            "lost the connection to worker; waiting up to 8 s for it to come back"
        );
        for reply in [&mut step.reply, &mut rejoined.reply] {
            assert!(matches!(
                reply.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
        }

        // A suspension longer than either grace must not expire either plan step.
        tokio::time::advance(HOUR).await;
        tokio::task::yield_now().await;
        for reply in [&mut step.reply, &mut rejoined.reply] {
            assert!(matches!(
                reply.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
        }
        let awake = tokio::time::Instant::now();
        for (reply, reason) in [
            (
                &mut step.reply,
                "peer disconnected before returning a result",
            ),
            (
                &mut rejoined.reply,
                "it didn't come back after this agent restarted",
            ),
        ] {
            let error = tokio::time::timeout(step_task_grace + Duration::from_secs(1), reply)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(awake.elapsed() >= step_task_grace - task_grace);
            assert_eq!(error, reason);
        }
    }

    #[tokio::test]
    async fn plan_step_results_outlast_the_ordinary_cache_and_expire_after_a_day() {
        let (worker, _events) = Agent::bind(local_peer("worker")).await.unwrap();
        let inner = &worker.inner;
        let peer = SecretKey::generate().public();
        let (_, mut answers) = register_task_peer(&worker, peer, 1);
        let task = LlmTask::new(Provider::Copilot, "completed work");
        let origin = Origin {
            step: Some("answer".into()),
            ..Origin::default()
        };
        tokio::time::pause();
        for (task_id, origin) in [(1, None), (2, Some(&origin))] {
            let key = (peer, task_id);
            let _stop = inner.begin_serving(1, key, &task, origin).unwrap();
            inner.finish_serving(
                key,
                task.clone(),
                Message::TaskResult {
                    task_id,
                    ok: true,
                    output: "cached answer".into(),
                    evidence: None,
                    patch: None,
                    refused: false,
                    stopped: None,
                    model: None,
                    usage: None,
                },
            );
        }

        tokio::time::advance(RECENT_RESULTS).await;
        assert!(inner.begin_serving(1, (peer, 1), &task, None).is_some());
        inner.unregister(peer, 1).unwrap();
        inner.expire_disconnect(peer, 1, false);
        assert!(answers.try_recv().is_err());
        let (_, mut answers) = register_task_peer(&worker, peer, 2);
        assert!(
            inner
                .begin_serving(2, (peer, 2), &task, Some(&origin))
                .is_none()
        );
        assert!(matches!(
            answers.try_recv().unwrap(),
            Message::TaskResult { task_id: 2, output, .. } if output == "cached answer"
        ));

        tokio::time::advance(STEP_RETENTION - RECENT_RESULTS).await;
        assert!(
            inner
                .begin_serving(2, (peer, 2), &task, Some(&origin))
                .is_some()
        );
    }
}
