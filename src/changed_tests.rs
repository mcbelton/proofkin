//! The built-in `changed` check (issue #1319): the Rust tests a step's change adds or edits,
//! run before its pull request opens. The runtime runs it outside the model's sandbox, as it
//! runs the folder's other checks, and it compares the step's folder with the commit the step
//! started from. It runs two kinds of test only:
//!
//! - the test functions the change adds or edits, wherever they are;
//! - the unit tests of the source files under `src/` it changes: every test function in such a
//!   file, which is how its `#[cfg(test)]` modules hold them.
//!
//! It never runs a whole integration test file under `tests/`, even one the change touches,
//! nor the whole suite: the pull request's CI does. A test that fails is run on the commit the
//! step started from too: one that fails there as well (a test that fails on this worker
//! without the change, a Windows-only failure say) doesn't fail the check, which names it. A
//! test the change adds isn't on that commit, so its failure always counts.
//!
//! Where the step's work goes to a pull request whose CI runs the folder's tests, a selection
//! too large for this worker is left to that CI, as CI-fix rounds leave the whole suite to it
//! (#2246, #2790): one its tests' recorded times on this worker estimate at over
//! [`LEAVE_OVER`] on the clock, or whose last run the time limit stopped (#4668). None of its
//! tests run then, and the check passes saying so (see [`choose`]).
//!
//! When it passed in a round and runs again on the same change with only the base merged in, it
//! selects from what the merge changed since ([`choose_after_merge`]).
//!
//! It also reads how long tests took from the output of `changed` and of a check that runs the
//! folder's whole suite ([`TestOutput`]), which the worker keeps ([`TestTimes`], issue #4668).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;

use crate::check_history::{BinaryRun, BinaryTime, CheckTime, TestRun, TestTimes, Took};
use crate::check_slots::CheckSlots;
use crate::evidence::{CheckOptions, CheckProgress, CheckResult};
use crate::plan::on_heap;
use crate::profile::INHERITED_CREDENTIAL_VARS;
use crate::pulls::ci::{Loaded, included_files, test_modules};
use crate::spec::CHANGED;

/// The first release whose workers run the `changed` check: a plan check refuses it on
/// older ones, which don't know it.
pub const SINCE: &str = "0.56.0";

/// Characters of the check's output kept: its summary, after the end of each failed run.
const OUTPUT_KEPT: usize = 8_000;
/// Characters kept of each failed run's output.
const RUN_KEPT: usize = 3_000;
/// The longest command line one run may have: Windows' shell takes up to 8191 characters, so
/// many tests are run a share at a time.
const MAX_COMMAND: usize = 6_000;

/// The estimated run time over which a selection is left to the pull request's CI.
pub const LEAVE_OVER: Duration = Duration::from_secs(10 * 60);
/// How the line that says a selection was left to the pull request's CI starts, in the check's
/// output: `left to CI: changed selects N of M tests (…)`.
pub const LEFT_TO_CI: &str = "left to CI: changed selects ";
/// How the check's output starts when the change has no test for it to run.
const NOTHING_TO_RUN: &str = "Nothing to run: ";
const UNMAPPED: &str = "Not run: the tests in ";
const NO_TARGET: &str = ", which no Cargo target is known to hold.";
/// How the check's output starts when a merge of the base left it no test to run.
const RAN_NO_TEST: &str = "Ran no test: ";
/// How the check says that it selected only from what a merge of the base changed.
const SELECTED_AFTER_MERGE: &str = "Selected only what the merge of the base changed since ";
/// The files besides Rust code that say how the tests are built, their dependencies and the
/// toolchain, as CODEOWNERS-style patterns.
const BUILT_BY: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "build.rs",
    ".cargo",
    "rust-toolchain",
    "rust-toolchain.toml",
];

/// A Cargo target whose tests the check runs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    /// The package's library (`--lib`): the unit tests of the files under `src/`.
    Lib,
    /// Its binaries (`--bins`), where it has no library or the file is a binary's.
    Bins,
    /// The integration test target of this name under `tests/` (`--test NAME`).
    Test(String),
}

impl Target {
    pub(crate) fn arguments(&self) -> Vec<String> {
        match self {
            Self::Lib => vec!["--lib".to_owned()],
            Self::Bins => vec!["--bins".to_owned()],
            Self::Test(name) => vec!["--test".to_owned(), name.clone()],
        }
    }

    fn args(&self) -> String {
        self.arguments().join(" ")
    }
}

/// Where a test runs: the package (its folder in the step's folder, empty for the folder
/// itself) and its target there.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Unit {
    pub package: String,
    pub target: Target,
}

/// A test the check runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selected {
    pub unit: Unit,
    /// Its name as the test harness prints it, which `--exact` matches.
    pub name: String,
    /// The commit the step started from doesn't have it.
    pub added: bool,
    /// Another file that its target may load has a test of this name too, so that the harness
    /// has one doesn't prove that it is this one. Told only where there are `others`.
    pub shared: bool,
    /// The other targets that may hold it, each with its name there and whether that is
    /// `shared`, when only a `cfg` that can't be told decides which does. Each is tried once the
    /// harness of the one before it turns out not to have the test, or to have one by a shared
    /// name.
    pub others: Vec<(Target, String, bool)>,
}

/// A Rust file the change adds, edits, moves or deletes, as it was on the commit the step
/// started from and as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// Its path in the step's folder now (with `/`).
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// The tests the check runs for `changes` in the step's folder `dir`, and the files with
/// tests it can't tell the target of (a module of the integration tests that isn't one, say),
/// which it doesn't run.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Selection {
    pub tests: Vec<Selected>,
    pub unmapped: Vec<String>,
}

/// What a run of check changed selected and didn't run while it ran the rest: the tests it
/// couldn't find by name in their targets, and the files with tests no Cargo target is known
/// to hold. Empty when it ran all it selected, or left them all to the pull request's CI.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// How many tests it selected to run.
    pub selected: usize,
    pub tests: Vec<String>,
    pub files: Vec<String>,
    /// A successful check can still have left everything to CI, skipped an ignored
    /// test or discounted a failure on the base. None is a reusable test pass.
    pub(crate) all_passed: bool,
}

impl Skipped {
    pub fn is_empty(&self) -> bool {
        self.tests.is_empty() && self.files.is_empty()
    }
}

/// What check changed estimates its selection's time from, where the step's work goes to a
/// pull request whose CI runs the folder's tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestCi {
    /// How long the folder's tests took on this worker.
    pub times: TestTimes,
    /// How many tests of a binary run at the same time.
    pub threads: usize,
}

/// What check changed does with a change: the tests it selects, and whether it leaves them
/// all to the pull request's CI.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Choice {
    pub selection: Selection,
    /// Why none of the selected tests run on this worker: `left to CI: changed selects N of M
    /// tests`, and what made it too many. None: they run.
    pub left_to_ci: Option<String>,
}

/// The tests check changed selects for `changes` in the step's folder `dir` ([`select`]), and
/// whether it leaves them to the pull request's CI. Only with `ci`, where the step's work goes
/// to a pull request whose CI runs the folder's tests: when the time limit stopped the last run
/// of the same tests on this worker after over [`LEAVE_OVER`], or when it estimates them at over
/// that on the clock ([`estimate`]). With no recorded time to estimate from, they run, which
/// records them.
pub fn choose(dir: &Path, changes: &[FileChange], ci: Option<&PullRequestCi>) -> Choice {
    choice_of(dir, select(dir, changes), ci)
}

/// What [`choose`] does when the check passed on `changes` before only the base was merged in,
/// which changed `merged`: it selects from the files both changed ([`select_after_merge`]).
fn choose_after_merge(
    dir: &Path,
    changes: &[FileChange],
    merged: &[FileChange],
    ci: Option<&PullRequestCi>,
) -> Choice {
    choice_of(dir, select_after_merge(dir, changes, merged), ci)
}

fn choice_of(dir: &Path, selection: Selection, ci: Option<&PullRequestCi>) -> Choice {
    let left_to_ci = ci
        .filter(|_| !selection.tests.is_empty())
        .and_then(|ci| too_many(dir, &selection.tests, ci));
    Choice {
        selection,
        left_to_ci,
    }
}

/// Why the tests `selected` in the step's folder `dir` are too many to run on this worker
/// (see [`choose`]); none if they aren't. The suite it counts them in is every test function
/// of the folder's Rust files a Cargo target holds.
fn too_many(dir: &Path, selected: &[Selected], ci: &PullRequestCi) -> Option<String> {
    let binaries = selected_binaries(dir, selected);
    let why = if let Some(run) = stopped_run(dir, &binaries, selected, &ci.times) {
        format!(
            "the time limit stopped their last run on this worker after {}, {}",
            crate::check_history::span(run.millis),
            longest_of(run, &binaries)
        )
    } else {
        let estimate = estimate(dir, &binaries, ci)
            .filter(|estimate| u128::from(estimate.millis) > LEAVE_OVER.as_millis())?;
        format!(
            "an estimated {} on this worker from its recorded {}, over {} min",
            crate::check_history::span(estimate.millis),
            estimate.from,
            LEAVE_OVER.as_secs() / 60
        )
    };
    let suite = suite_size(dir).max(selected.len());
    Some(format!(
        "{LEFT_TO_CI}{} of {suite} tests ({why}); the pull request's CI runs the tests, \
         so none ran on this worker.",
        selected.len()
    ))
}

/// The selected tests of a unit, and the root files in the step's folder of the binaries that
/// hold them, as [`TestTimes`] names them: one, or each of a package's programs (`--bins`).
struct Binaries<'a> {
    unit: &'a Unit,
    files: Vec<String>,
    tests: Vec<&'a str>,
}

fn selected_binaries<'a>(dir: &Path, selected: &'a [Selected]) -> Vec<Binaries<'a>> {
    by_unit(selected)
        .into_iter()
        .map(|(unit, tests)| Binaries {
            unit,
            files: root_files(dir, unit),
            tests,
        })
        .collect()
}

/// The names of `tests` by the unit they run in.
fn by_unit<'a>(tests: impl IntoIterator<Item = &'a Selected>) -> BTreeMap<&'a Unit, Vec<&'a str>> {
    let mut units: BTreeMap<&Unit, Vec<&str>> = BTreeMap::new();
    for test in tests {
        units.entry(&test.unit).or_default().push(&test.name);
    }
    units
}

/// The root files of the binaries of `unit` that are in the step's folder `dir`.
fn root_files(dir: &Path, unit: &Unit) -> Vec<String> {
    let mut files = match &unit.target {
        Target::Lib => vec!["src/lib.rs".to_owned()],
        Target::Test(name) => vec![format!("tests/{name}.rs"), format!("tests/{name}/main.rs")],
        Target::Bins => {
            let programs = std::fs::read_dir(dir.join(&unit.package).join("src/bin"));
            let mut files: Vec<String> = programs
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .map(|name| {
                    if name.ends_with(".rs") {
                        format!("src/bin/{name}")
                    } else {
                        format!("src/bin/{name}/main.rs")
                    }
                })
                .collect();
            files.push("src/main.rs".to_owned());
            files
        }
    };
    if !unit.package.is_empty() {
        for file in &mut files {
            *file = format!("{}/{file}", unit.package);
        }
    }
    files.retain(|file| dir.join(file).is_file());
    files.sort_unstable();
    files
}

/// One binary of a [`Binaries`], by its root file, and which of the selected tests it runs.
struct Program<'a> {
    files: Vec<String>,
    tests: BTreeSet<&'a str>,
}

/// The binaries of `binaries` that run any of its tests. `--bins` starts each program with the
/// names of all the tests, so tests of the same name in two of them both run. The tests no
/// program is known to hold count once, as of any of them.
fn programs<'a>(dir: &Path, binaries: &Binaries<'a>, times: &TestTimes) -> Vec<Program<'a>> {
    let mut rest = Program {
        files: binaries.files.clone(),
        tests: binaries.tests.iter().copied().collect(),
    };
    if binaries.files.len() < 2 {
        return vec![rest];
    }
    let mut read = BTreeMap::new();
    let mut programs = Vec::new();
    for file in &binaries.files {
        let recorded = times.binaries.get(file);
        let tests: BTreeSet<&str> = binaries
            .tests
            .iter()
            .copied()
            .filter(|test| {
                recorded.is_some_and(|binary| binary.tests.contains_key(*test))
                    || holds(dir, &binaries.unit.package, file, test, &mut read)
            })
            .collect();
        rest.tests.retain(|test| !tests.contains(test));
        if !tests.is_empty() {
            programs.push(Program {
                files: vec![file.clone()],
                tests,
            });
        }
    }
    if !rest.tests.is_empty() {
        programs.push(rest);
    }
    programs
}

/// Whether the program of `package` with the root file `root` (a path in the step's folder
/// `dir`) holds the test `name`: in that file, in the file of one of its modules, or in one that
/// such a file includes by `include!`. `read` keeps the names of the tests in each file it reads.
fn holds(
    dir: &Path,
    package: &str,
    root: &str,
    name: &str,
    read: &mut BTreeMap<String, BTreeSet<String>>,
) -> bool {
    let mut has = |file: String, test: &str| {
        let tests = read.entry(file).or_insert_with_key(|file| {
            let text_of = |file: &str| {
                let text = std::fs::read_to_string(dir.join(file)).unwrap_or_default();
                text.replace('\r', "")
            };
            let text = text_of(file);
            let mut tests: BTreeSet<String> = (test_functions(&text).into_iter())
                .map(|(name, _)| name)
                .collect();
            for (scope, included) in included_files(file, &text) {
                for (name, _) in test_functions(&text_of(&included)) {
                    tests.insert([scope.as_slice(), &[name]].concat().join("::"));
                }
            }
            tests
        });
        tests.contains(test)
    };
    if has(root.to_owned(), name) {
        return true;
    }
    let Some(folder) = root.strip_suffix("/main.rs") else {
        return false;
    };
    // In a package with a library, the modules beside `src/main.rs` are the library's.
    if !folder.contains("src/bin/") && dir.join(package).join("src/lib.rs").is_file() {
        return false;
    }
    name.match_indices("::").any(|(at, _)| {
        let module = format!("{folder}/{}", name[..at].replace("::", "/"));
        let test = &name[at + 2..];
        has(format!("{module}.rs"), test) || has(format!("{module}/mod.rs"), test)
    })
}

/// The last run of exactly the tests `selected`, of `binaries`, when the time limit stopped it
/// after over [`LEAVE_OVER`]: they take at least that long, however short the times of those
/// that finished. A shorter limit's stop doesn't say that they take over that. None once each
/// of them has passed in a later run, in every program that has it ([`programs`]): their times
/// then say how long they take.
fn stopped_run<'t>(
    dir: &Path,
    binaries: &[Binaries],
    selected: &[Selected],
    times: &'t TestTimes,
) -> Option<&'t CheckTime> {
    let id = selection_id(selected);
    let last = times
        .runs
        .iter()
        .rfind(|run| run.selection.as_ref() == Some(&id) && run.tells_time())
        .filter(|run| run.at_least && u128::from(run.millis) > LEAVE_OVER.as_millis())?;
    let mut programs = binaries.iter().flat_map(|of| programs(dir, of, times));
    let finished_since = programs.all(|program| {
        program.tests.iter().all(|test| {
            let mut recorded = program.files.iter().filter_map(|f| times.binaries.get(f));
            recorded.any(|b| b.tests.get(*test).is_some_and(|t| t.at_ms > last.at_ms))
        })
    });
    (!finished_since).then_some(last)
}

/// What [`CheckTime::selection`] is for the tests `selected`: the same for the same tests, in
/// any order. A name selected twice in one command, for two programs, counts once, as every
/// program runs it either way; in two commands ([`batches`]) it runs, and counts, twice.
fn selection_id<'a>(selected: impl IntoIterator<Item = &'a Selected>) -> String {
    let mut tests: Vec<(&str, String, &str)> = Vec::new();
    for (unit, names) in by_unit(selected) {
        for batch in batches(unit, &names, true) {
            let names: BTreeSet<&str> = batch.into_iter().collect();
            let named = |name| (unit.package.as_str(), unit.target.args(), name);
            tests.extend(names.into_iter().map(named));
        }
    }
    tests.sort_unstable();
    crate::evidence::sha256_hex(format!("{tests:?}").as_bytes())
}

/// How long check changed's selection takes on this worker.
struct Estimate {
    millis: u64,
    /// The recorded times it is from, and the binary that takes most of it.
    from: String,
}

/// How long the tests of `binaries`, in the step's folder `dir`, take on the clock, from the
/// times recorded on this worker. `cargo test` runs the binaries, and each of a package's
/// programs, one after another, so their times add up; the tests of each run at the same time
/// ([`on_the_clock`]). A test takes the median of its last recorded times, and one with none
/// its binary's median. When a binary has no test times, the last run of `changed` that ran the
/// same binaries, and didn't end with a failed test, counts, if it took longer than the others'
/// tests. None when neither says anything.
fn estimate(dir: &Path, binaries: &[Binaries], ci: &PullRequestCi) -> Option<Estimate> {
    let known: Vec<(Program, Option<u64>)> = binaries
        .iter()
        .flat_map(|of| {
            let programs = programs(dir, of, &ci.times).into_iter();
            programs.map(move |program| {
                let millis = program_estimate(of, &program, ci);
                (program, millis)
            })
        })
        .collect();
    let millis = known
        .iter()
        .filter_map(|(_, millis)| *millis)
        .fold(0, u64::saturating_add);
    if known.iter().any(|(_, millis)| millis.is_none()) {
        let mut files: Vec<&String> = binaries.iter().flat_map(|b| &b.files).collect();
        files.sort_unstable();
        let same = |run: &&CheckTime| {
            run.check == CHANGED
                && run.tells_time()
                && !files.is_empty()
                && run.binaries.iter().eq(files.iter().copied())
        };
        let last = ci.times.runs.iter().rfind(same);
        if let Some(run) = last.filter(|run| run.millis > millis) {
            return Some(Estimate {
                millis: run.millis,
                from: format!(
                    "time for the last changed run of the same binaries, {}",
                    longest_of(run, binaries)
                ),
            });
        }
    }
    let (longest, most) = known
        .iter()
        .filter_map(|(binary, millis)| Some((binary, (*millis)?)))
        .max_by_key(|(_, millis)| *millis)?;
    Some(Estimate {
        millis,
        from: format!(
            "times for the tests, {} of it in {}",
            crate::check_history::span(most),
            named(&longest.files)
        ),
    })
}

/// Which binary took most of `run`, a run of `binaries`, or which it ran when that isn't known.
fn longest_of(run: &CheckTime, binaries: &[Binaries]) -> String {
    match &run.longest {
        Some(longest) => format!("most of it in {}", named(std::slice::from_ref(longest))),
        None => {
            let files: Vec<String> = binaries.iter().flat_map(|b| b.files.clone()).collect();
            format!("in {}", named(&files))
        }
    }
}

/// How long the tests of `program`, of `binaries`, take on the clock, from the times recorded
/// of its tests; none when it has none.
fn program_estimate(binaries: &Binaries, program: &Program, ci: &PullRequestCi) -> Option<u64> {
    let recorded: BTreeMap<&str, u64> = program
        .files
        .iter()
        .filter_map(|file| ci.times.binaries.get(file))
        .flat_map(|times| &times.tests)
        .filter_map(|(name, time)| Some((name.as_str(), time.typical_millis()?)))
        .collect();
    let all: Vec<u64> = recorded.values().copied().collect();
    let typical = crate::check_history::median(&all)?;
    // Each command of `commands` starts the binary again, once the one before has ended.
    let mut total = 0u64;
    for mut names in batches(binaries.unit, &binaries.tests, true) {
        names.retain(|name| program.tests.contains(name));
        // The harness starts them by name, and one named twice, for two programs, only once.
        names.sort_unstable();
        names.dedup();
        let times = names
            .iter()
            .map(|name| recorded.get(name).copied().unwrap_or(typical));
        total = total.saturating_add(on_the_clock(times, ci.threads));
    }
    Some(total)
}

/// How long tests that take `times` run on the clock when each starts as soon as one of
/// `threads` is free, in their order, as the test harness starts them.
fn on_the_clock(times: impl Iterator<Item = u64>, threads: usize) -> u64 {
    let mut busy_until = BinaryHeap::from(vec![Reverse(0u64); threads.max(1)]);
    let mut ended = 0;
    for millis in times {
        let Reverse(free) = busy_until.pop().unwrap_or_default();
        let end = free.saturating_add(millis);
        ended = ended.max(end);
        busy_until.push(Reverse(end));
    }
    ended
}

/// How many tests of a binary its harness runs at the same time, with the environment
/// variables `env`: `RUST_TEST_THREADS`, or as many as the machine has processors.
pub(crate) fn test_threads(env: &[(String, String)]) -> usize {
    const VAR: &str = "RUST_TEST_THREADS";
    env.iter()
        .rfind(|(name, _)| name == VAR)
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var(VAR).ok())
        .and_then(|value| value.trim().parse().ok())
        .filter(|threads| *threads > 0)
        .or_else(|| std::thread::available_parallelism().ok().map(usize::from))
        .unwrap_or(1)
}

/// How many test functions the Rust files of the step's folder `dir` that a Cargo target
/// holds have, besides those in hidden folders, `target` and `node_modules`.
fn suite_size(dir: &Path) -> usize {
    let mut count = 0;
    let mut targets = TestTargets::default();
    let mut folders = vec![String::new()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(dir.join(&folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let (Ok(kind), Some(name)) = (entry.file_type(), file_name.to_str()) else {
                continue;
            };
            let path = if folder.is_empty() {
                name.to_owned()
            } else {
                format!("{folder}/{name}")
            };
            if kind.is_dir() {
                if !name.starts_with('.') && name != "target" && name != "node_modules" {
                    folders.push(path);
                }
            } else if kind.is_file()
                && name.ends_with(".rs")
                && package_of(dir, &path)
                    .and_then(|(package, rel)| target_of(&dir.join(package), &rel, &mut targets))
                    .is_some()
                && let Ok(text) = std::fs::read_to_string(entry.path())
            {
                count += test_functions(&text.replace('\r', "")).len();
            }
        }
    }
    count
}

/// The test functions in Rust source `text`: each one's path in its file (`tests::adds` for
/// `fn adds` in `mod tests`) with its text, from its first attribute to its closing brace.
/// A test function is one with an attribute named `test` (`#[test]`, `#[tokio::test]`).
pub fn test_functions(text: &str) -> Vec<(String, String)> {
    let tokens = tokens(text);
    let mut found = Vec::new();
    let mut mods: Vec<(&str, usize)> = Vec::new();
    let mut depth = 0usize;
    // Where the attributes before the next item start, and whether one marks a test.
    let mut attributes: Option<usize> = None;
    let mut test = false;
    let mut i = 0;
    while i < tokens.len() {
        let (start, token) = tokens[i];
        let at = i;
        let next = |n: usize| tokens.get(at + n).map(|(_, t)| *t);
        match token {
            Token::Punct('#') if matches!(next(1), Some(Token::Punct('[' | '!'))) => {
                let open = if next(1) == Some(Token::Punct('!')) {
                    i + 2
                } else {
                    i + 1
                };
                let Some(close) = matching(&tokens, open, '[', ']') else {
                    break;
                };
                let path: Vec<&str> = tokens[open + 1..close]
                    .iter()
                    .map_while(|(_, t)| match t {
                        Token::Ident(name) => Some(Some(*name)),
                        Token::Punct(':') => Some(None),
                        _ => None,
                    })
                    .flatten()
                    .collect();
                test |= path.last() == Some(&"test") && path.first() != Some(&"cfg");
                attributes.get_or_insert(start);
                i = close + 1;
                continue;
            }
            Token::Ident("mod") => {
                if let (Some(Token::Ident(name)), Some(Token::Punct('{'))) = (next(1), next(2)) {
                    depth += 1;
                    mods.push((name, depth));
                    i += 3;
                    (attributes, test) = (None, false);
                    continue;
                }
            }
            Token::Ident("fn") if test => {
                if let Some(Token::Ident(name)) = next(1)
                    && let Some(open) = (i + 2..tokens.len())
                        .find(|&j| matches!(tokens[j].1, Token::Punct('{' | ';')))
                        .filter(|&j| tokens[j].1 == Token::Punct('{'))
                    && let Some(close) = matching(&tokens, open, '{', '}')
                {
                    let mut path: Vec<&str> = mods.iter().map(|(m, _)| *m).collect();
                    path.push(name);
                    let from = attributes.unwrap_or(start);
                    let to = tokens[close].0 + 1;
                    found.push((path.join("::"), text[from..to].to_owned()));
                    i = close + 1;
                    (attributes, test) = (None, false);
                    continue;
                }
            }
            Token::Punct('{') => {
                depth += 1;
                (attributes, test) = (None, false);
            }
            Token::Punct('}') => {
                if mods.last().is_some_and(|(_, d)| *d == depth) {
                    mods.pop();
                }
                depth = depth.saturating_sub(1);
                (attributes, test) = (None, false);
            }
            Token::Punct(';') => (attributes, test) = (None, false),
            _ => {}
        }
        i += 1;
    }
    found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Ident(&'a str),
    Punct(char),
}

/// The index of the token that closes the `open` one at `from` (`[` with `]`, `{` with `}`).
fn matching(tokens: &[(usize, Token<'_>)], from: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (i, (_, token)) in tokens.iter().enumerate().skip(from) {
        match token {
            Token::Punct(c) if *c == open => depth += 1,
            Token::Punct(c) if *c == close => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Rust source's identifiers and punctuation, with their byte offsets: comments, strings,
/// raw strings, byte strings and character literals are skipped, so a brace in one doesn't
/// count.
fn tokens(text: &str) -> Vec<(usize, Token<'_>)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        // Only a malformed escape can leave `i` inside a character: go on to its end.
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let c = bytes[i];
        if c == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
        } else if c == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let mut depth = 0usize;
            while i < bytes.len() {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
        } else if c == b'"' {
            i = after_string(bytes, i + 1);
        } else if c == b'\'' {
            i = after_quote(text, i);
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &text[start..i];
            // A raw string (`r"…"`, `br#"…"#`, `cr"…"`) or a byte or C string (`b"…"`).
            let hashes = bytes[i..].iter().take_while(|b| **b == b'#').count();
            if matches!(word, "r" | "br" | "cr") && bytes.get(i + hashes) == Some(&b'"') {
                let end = format!("\"{}", "#".repeat(hashes));
                let body = i + hashes + 1;
                i = text[body..]
                    .find(&end)
                    .map_or(bytes.len(), |n| body + n + end.len());
            } else if matches!(word, "b" | "c") && bytes.get(i) == Some(&b'"') {
                i = after_string(bytes, i + 1);
            } else if word == "b" && bytes.get(i) == Some(&b'\'') {
                i = after_quote(text, i);
            } else {
                out.push((start, Token::Ident(word)));
            }
        } else {
            if c.is_ascii_punctuation() {
                out.push((i, Token::Punct(char::from(c))));
            }
            i += text[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

/// Where a string whose text starts at `from` ends: after its closing quote.
fn after_string(bytes: &[u8], mut from: usize) -> usize {
    while from < bytes.len() {
        match bytes[from] {
            b'\\' => from += 2,
            b'"' => return from + 1,
            _ => from += 1,
        }
    }
    bytes.len()
}

/// Where what starts with the quote at `at` ends: after a character literal (`'a'`, `'\n'`,
/// `'\u{7f}'`), or after the quote of a lifetime (`'a`).
fn after_quote(text: &str, at: usize) -> usize {
    let rest = &text[at + 1..];
    if let Some(escaped) = rest.strip_prefix('\\') {
        let skip = escaped.chars().next().map_or(0, char::len_utf8);
        return escaped[skip..]
            .find('\'')
            .map_or(text.len(), |n| at + 2 + skip + n + 1);
    }
    let mut chars = rest.chars();
    match (chars.next(), chars.next()) {
        (Some(c), Some('\'')) => at + 1 + c.len_utf8() + 1,
        _ => at + 1,
    }
}

/// The tests the check runs for `changes` in the step's folder `dir` (see the module's
/// documentation): every test function of a file under a package's `src/` it changes, and of
/// other files only the test functions it adds or edits.
pub fn select(dir: &Path, changes: &[FileChange]) -> Selection {
    let mut selection = Selection::default();
    let mut targets = TestTargets::default();
    for change in changes {
        let Some(after) = &change.after else {
            continue;
        };
        // Git may check a file out with CRLF line ends that it stores with LF.
        let now = test_functions(&after.replace('\r', ""));
        if now.is_empty() {
            continue;
        }
        let place = package_of(dir, &change.path).and_then(|(package, rel)| {
            let root = dir.join(&package);
            let found = targets_of(&root, &rel, &mut targets);
            let integration = found.first()?.2;
            let several = found.len() > 1;
            let mut places = found.into_iter().map(|(target, prefix, _)| {
                let taken = match &target {
                    Target::Test(name) if several => {
                        names_in_other_files(&root, &rel, name, &targets)
                    }
                    _ => BTreeSet::new(),
                };
                (target, prefix, taken)
            });
            let (target, prefix, taken) = places.next()?;
            let others: Vec<_> = places.collect();
            let unit = Unit { package, target };
            Some((unit, prefix, taken, integration, others))
        });
        let Some((unit, prefix, taken, integration, others)) = place else {
            selection.unmapped.push(change.path.clone());
            continue;
        };
        let before: BTreeMap<String, String> = change
            .before
            .as_deref()
            .map(|text| test_functions(&text.replace('\r', "")))
            .unwrap_or_default()
            .into_iter()
            .collect();
        for (path, text) in now {
            let was = before.get(&path);
            if integration && was == Some(&text) {
                continue;
            }
            let name_under = |prefix: &str| {
                if prefix.is_empty() {
                    path.clone()
                } else {
                    format!("{prefix}::{path}")
                }
            };
            let name = name_under(&prefix);
            selection.tests.push(Selected {
                unit: unit.clone(),
                shared: taken.contains(&name),
                name,
                added: was.is_none(),
                others: (others.iter())
                    .map(|(target, prefix, taken)| {
                        let name = name_under(prefix);
                        let shared = taken.contains(&name);
                        (target.clone(), name, shared)
                    })
                    .collect(),
            });
        }
    }
    selection
}

/// The tests of `changes` ([`select`]) in the files that `merged`, what a merge of the base
/// changed since the check passed on them, changes too, and the tests the merge itself changed
/// in those files. The base has the latter, so none counts as added. What the merge changed in
/// other files is the base's alone: the pull request's CI runs its tests.
fn select_after_merge(dir: &Path, changes: &[FileChange], merged: &[FileChange]) -> Selection {
    let shared = |of: &[FileChange], with: &[FileChange]| -> Vec<FileChange> {
        of.iter()
            .filter(|change| with.iter().any(|other| other.path == change.path))
            .cloned()
            .collect()
    };
    let mut selection = select(dir, &shared(changes, merged));
    for test in select(dir, &shared(merged, changes)).tests {
        let same = |t: &Selected| t.unit == test.unit && t.name == test.name;
        if !selection.tests.iter().any(same) {
            selection.tests.push(Selected {
                added: false,
                ..test
            });
        }
    }
    selection
}

/// What merging commit `base` into commit `passed` changed in the step's folder `dir`, if the
/// checkout is just that: Git's own merge of the two, with no conflict, edit or new file.
/// None if it isn't, or if Git can't tell; nor when the merge changed what builds the tests
/// ([`BUILT_BY`]) anywhere in the repository, which can break any of the change's tests.
async fn merged_since(dir: &Path, passed: &str, base: &str) -> Option<Vec<FileChange>> {
    let merge = ["merge-tree", "--write-tree", "--no-messages", passed, base];
    let tree = git(dir, &merge).await.ok()?;
    let edited = [
        "diff",
        "--name-only",
        "--no-ext-diff",
        "-z",
        tree.trim(),
        "--",
    ];
    let new = [
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
        ":/",
    ];
    for differs in [edited, new] {
        if !git(dir, &differs).await.ok()?.is_empty() {
            return None;
        }
    }
    let files = crate::check_scope::changed_files(dir, passed).await.ok()?;
    let builds = |file: &String| {
        let mut patterns = BUILT_BY.iter();
        patterns.any(|pattern| crate::pulls::approvals::path_matches(pattern, file))
    };
    if files.iter().any(builds) {
        return None;
    }
    changes(dir, passed).await.ok()
}

/// What a check changed of `results` says of a merge of the base it ran after: that it ran no
/// test, or only those of what the merge changed. None when none says so.
pub(crate) fn after_merge_note(results: &[CheckResult]) -> Option<String> {
    let lines: Vec<&str> = results
        .iter()
        .filter(|result| result.name == CHANGED)
        .flat_map(|result| result.output.lines())
        .filter(|line| line.starts_with(RAN_NO_TEST) || line.starts_with(SELECTED_AFTER_MERGE))
        .collect();
    (!lines.is_empty()).then(|| format!("Check changed: {}", lines.join(" ")))
}

/// Whether `result` is a pass of check changed on tests it selected: not a failed or stopped
/// check, one left to the pull request's CI, or one of a change with no test to run.
pub(crate) fn really_passed(result: &CheckResult) -> bool {
    result.name == CHANGED
        && result.passed
        && !result.timed_out_to_ci
        && !result.output.starts_with(LEFT_TO_CI)
        && !result.output.starts_with(NOTHING_TO_RUN)
        && unmapped_note(result).is_none()
}

/// Only the check's final summary line, not a test's own output. The signed output carries it
/// to the card, except where the check left its tests to CI: its result isn't signed then, so
/// [`crate::evidence::Evidence::left_to_ci_warning`] does.
pub(crate) fn unmapped_note(result: &CheckResult) -> Option<&str> {
    if result.name != CHANGED {
        return None;
    }
    let line = result.output.lines().next_back()?;
    (line.starts_with(UNMAPPED) && line.ends_with(NO_TARGET)).then_some(line)
}

/// The package `file` (a path in `dir`) belongs to: the nearest folder above it in `dir` with
/// a `Cargo.toml` (empty for `dir` itself), and the file's path in it.
fn package_of(dir: &Path, file: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = file.split('/').collect();
    (0..parts.len()).rev().find_map(|n| {
        let package = parts[..n].join("/");
        dir.join(&package)
            .join("Cargo.toml")
            .is_file()
            .then(|| (package, parts[n..].join("/")))
    })
}

/// An integration target that loads a file, with the file's harness prefix there.
/// Those that do for certain sort before those an unknown `cfg` decides.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Owner {
    uncertain: bool,
    target: String,
    prefix: String,
}

/// Read a package's integration roots once per selection or tool call. Each
/// file has all its targets, in the order of [`Owner`].
type Owners = BTreeMap<String, Vec<Owner>>;
pub(crate) type TestTargets = BTreeMap<PathBuf, Owners>;

fn owners(package: &Path) -> Owners {
    let mut owners = Owners::new();
    let Ok(package) = package.canonicalize() else {
        return owners;
    };
    let tests = package.join("tests");
    if !std::fs::symlink_metadata(&tests).is_ok_and(|meta| meta.is_dir()) {
        return owners;
    }
    let Ok(entries) = std::fs::read_dir(&tests) else {
        return owners;
    };
    let read = |file: &str| read_test_file(&package, file);
    for entry in entries.flatten() {
        let (Ok(kind), Ok(file)) = (entry.file_type(), entry.file_name().into_string()) else {
            continue;
        };
        let (name, root) = if kind.is_dir() && entry.path().join("main.rs").is_file() {
            (file.as_str(), format!("tests/{file}/main.rs"))
        } else if kind.is_file()
            && let Some(name) = file.strip_suffix(".rs")
        {
            (name, format!("tests/{file}"))
        } else {
            continue;
        };
        if name.is_empty() || name.starts_with(['-', '.']) {
            continue;
        }
        for (path, loads) in test_modules(root, &read) {
            let loads = loads.into_iter().map(|Loaded { prefix, uncertain }| Owner {
                uncertain,
                target: name.to_owned(),
                prefix,
            });
            owners.entry(path).or_default().extend(loads);
        }
    }
    for owners in owners.values_mut() {
        owners.sort_unstable();
    }
    owners
}

/// The text of `file` in the `tests` folder of `package`, a canonical path: none through a link.
fn read_test_file(package: &Path, file: &str) -> Option<String> {
    let path = package.join(file);
    if !std::fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let real = path.canonicalize().ok()?;
    if !real.starts_with(package.join("tests")) {
        return None;
    }
    std::fs::read_to_string(real).ok()
}

/// The names that the tests of the files besides `rel` have in the integration target `target`
/// of `package`, where it loads them. `targets` has the package's, as [`targets_of`] read them.
fn names_in_other_files(
    package: &Path,
    rel: &str,
    target: &str,
    targets: &TestTargets,
) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let (Some(files), Ok(root)) = (targets.get(package), package.canonicalize()) else {
        return names;
    };
    for (file, owners) in files.iter().filter(|(file, _)| *file != rel) {
        let mut prefixes = (owners.iter())
            .filter(|owner| owner.target == target)
            .map(|owner| owner.prefix.as_str())
            .peekable();
        if prefixes.peek().is_none() {
            continue;
        }
        let Some(text) = read_test_file(&root, file) else {
            continue;
        };
        let tests = test_functions(&text.replace('\r', ""));
        for prefix in prefixes {
            names.extend(tests.iter().map(|(path, _)| name_under(prefix, path)));
        }
    }
    names
}

/// The name a harness gives the test at `path` in a file whose module path is `prefix`.
fn name_under(prefix: &str, path: &str) -> String {
    if prefix.is_empty() {
        path.to_owned()
    } else {
        format!("{prefix}::{path}")
    }
}

/// An integration target that may load a file, as only a `cfg` that can't be told decides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MayLoad {
    pub(crate) target: String,
    /// The names the file's tests have there, each with whether another file that the target may
    /// load has a test of that name too.
    pub(crate) tests: BTreeMap<String, bool>,
}

impl MayLoad {
    /// Whether the target has the file, as its harness has the tests `listed`: none if it has
    /// none of the file's tests, and false if each of those it has may be another file's.
    pub(crate) fn has_file(&self, listed: &BTreeSet<String>) -> Option<bool> {
        // A test with cases is listed as a module of them.
        let has = |name: &str| {
            listed.iter().any(|listed| {
                (listed.strip_prefix(name))
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
            })
        };
        (self.tests.iter())
            .filter(|(name, _)| has(name))
            .map(|(_, shared)| !shared)
            .max()
    }
}

/// Each target that may load the file at `rel` of `package`, when only the build can tell which
/// does: none if one does for certain, or none is known to.
pub(crate) fn may_load(package: &Path, rel: &str, targets: &mut TestTargets) -> Vec<MayLoad> {
    targets_of(package, rel, targets);
    let owners = (targets.get(package).and_then(|files| files.get(rel)))
        .filter(|owners| owners.iter().all(|owner| owner.uncertain));
    let (Some(owners), Ok(root)) = (owners, package.canonicalize()) else {
        return Vec::new();
    };
    let text = read_test_file(&root, rel).unwrap_or_default();
    let tests = test_functions(&text.replace('\r', ""));
    let mut found: Vec<MayLoad> = Vec::new();
    for owner in owners {
        let taken = names_in_other_files(package, rel, &owner.target, targets);
        let names = tests.iter().map(|(path, _)| {
            let name = name_under(&owner.prefix, path);
            let shared = taken.contains(&name);
            (name, shared)
        });
        match found.last_mut().filter(|last| last.target == owner.target) {
            Some(last) => last.tests.extend(names),
            None => found.push(MayLoad {
                target: owner.target.clone(),
                tests: names.collect(),
            }),
        }
    }
    found
}

/// The first of [`targets_of`].
pub(crate) fn target_of(
    package: &Path,
    rel: &str,
    targets: &mut TestTargets,
) -> Option<(Target, String, bool)> {
    targets_of(package, rel, targets).into_iter().next()
}

/// The target whose tests a package's file at `rel` holds, the module path of the
/// file in it, and whether it is an integration test's: the first that loads the
/// file for certain, or each that may when only the build can tell. None for a
/// file that no integration test is known to load.
fn targets_of(package: &Path, rel: &str, targets: &mut TestTargets) -> Vec<(Target, String, bool)> {
    let parts: Vec<&str> = rel.split('/').collect();
    let unit = |target, rest: &[&str]| vec![(target, module_path(rest), false)];
    let root = |name: &str| vec![(Target::Test(name.to_owned()), String::new(), true)];
    match parts.as_slice() {
        ["src", "lib.rs"] => unit(Target::Lib, &[]),
        ["src", "main.rs"] | ["src", "bin", _] | ["src", "bin", _, "main.rs"] => {
            unit(Target::Bins, &[])
        }
        ["src", "bin", _, rest @ ..] => unit(Target::Bins, rest),
        ["src", rest @ ..] if package.join("src").join("lib.rs").is_file() => {
            unit(Target::Lib, rest)
        }
        ["src", rest @ ..] => unit(Target::Bins, rest),
        ["tests", file] => file.strip_suffix(".rs").map(root).unwrap_or_default(),
        ["tests", name, "main.rs"] => root(name),
        ["tests", _, _, ..] => {
            let files = targets
                .entry(package.to_owned())
                .or_insert_with(|| owners(package));
            let owners = files.get(rel).map_or(&[][..], Vec::as_slice);
            let kept = match owners.first() {
                Some(first) if !first.uncertain => 1,
                _ => owners.len(),
            };
            (owners[..kept].iter())
                .map(|owner| {
                    let target = Target::Test(owner.target.clone());
                    (target, owner.prefix.clone(), true)
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The module path of a file at `rest` under its target's root folder: `a::b` for `a/b.rs`
/// and `a/b/mod.rs`.
fn module_path(rest: &[&str]) -> String {
    let mut names: Vec<&str> = rest.to_vec();
    if let Some(last) = names.pop() {
        let stem = last.strip_suffix(".rs").unwrap_or(last);
        if stem != "mod" {
            names.push(stem);
        }
    }
    names.join("::")
}

/// The Rust files of the step's folder `dir` that differ from commit `base`: changed,
/// added, moved or deleted, and new files Git doesn't ignore, each as it was and as it is.
pub async fn changes(dir: &Path, base: &str) -> Result<Vec<FileChange>> {
    let listed = git(
        dir,
        &[
            "diff",
            "--name-status",
            "-M",
            "-z",
            "--relative",
            "--no-ext-diff",
            base,
            "--",
        ],
    )
    .await?;
    let mut fields = listed.split('\0').filter(|f| !f.is_empty());
    // (path then, path now)
    let mut paths: Vec<(Option<String>, String)> = Vec::new();
    while let Some(status) = fields.next() {
        let first = fields.next().context("git didn't name a changed file")?;
        match status.chars().next() {
            Some('R' | 'C') => {
                let now = fields.next().context("git didn't name a moved file")?;
                let then = status.starts_with('R').then(|| first.to_owned());
                paths.push((then, now.to_owned()));
            }
            Some('A') => paths.push((None, first.to_owned())),
            _ => paths.push((Some(first.to_owned()), first.to_owned())),
        }
    }
    let untracked = git(dir, &["ls-files", "--others", "--exclude-standard", "-z"]).await?;
    paths.extend(
        untracked
            .split('\0')
            .filter(|f| !f.is_empty())
            .map(|f| (None, f.to_owned())),
    );
    let mut changes = Vec::new();
    for (then, now) in paths.into_iter().filter(|(_, now)| now.ends_with(".rs")) {
        let before = match &then {
            Some(path) => Some(git(dir, &["show", &format!("{base}:./{path}")]).await?),
            None => None,
        };
        let after = tokio::fs::read_to_string(dir.join(&now)).await.ok();
        changes.push(FileChange {
            path: now,
            before,
            after,
        });
    }
    Ok(changes)
}

pub(crate) async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=off"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for var in INHERITED_CREDENTIAL_VARS {
        cmd.env_remove(var);
    }
    let out = cmd.output().await.context("running git")?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What a run of tests said of each: passed, failed or ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    Ignored,
}

/// The tests `cargo test` output names with their outcome: from its `test NAME ... ok`
/// lines, and the `failures:` list at its end, which names the failed ones even when the
/// output kept was cut before their lines.
pub fn outcomes(output: &str) -> BTreeMap<String, Outcome> {
    let mut found = BTreeMap::new();
    let mut listing = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if listing {
            if line.starts_with(char::is_whitespace) && plain_name(trimmed) {
                found.insert(trimmed.to_owned(), Outcome::Failed);
                continue;
            }
            listing = false;
        }
        if trimmed == "failures:" {
            listing = true;
        } else if let Some(rest) = trimmed.strip_prefix("test ")
            && let Some((name, outcome)) = rest.split_once(" ... ")
            && plain_name(name)
        {
            let outcome = match outcome.split([',', ' ']).next() {
                Some("ok") => Outcome::Passed,
                Some("FAILED") => Outcome::Failed,
                Some("ignored") => Outcome::Ignored,
                _ => continue,
            };
            found.insert(name.to_owned(), outcome);
        }
    }
    found
}

/// Whether `name` is a plain test path, such as `shares::tests::keeps_ci_checks`.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(':')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

/// Reads how long tests took from the lines of a run's output, each as it comes (issue #4668).
///
/// `cargo test` names each binary on its standard error (`Running tests/ui.rs (…)`), and the
/// binary's harness writes to standard output, so the two go together by their order. The
/// harness says the binary's time (`finished in 1.20s`) but no test's own: [`own_times`] tells
/// the most it can be from when the tests' lines came. `cargo nextest run` says each test's own
/// time and no binary's, as it runs the tests of all of them together.
#[derive(Debug, Default)]
pub(crate) struct TestOutput {
    /// The binaries `cargo test` started, and when.
    binaries: Vec<(Source, Instant)>,
    harnesses: Vec<Harness>,
    /// When `cargo test` went on to the documentation's tests, which no binary holds.
    docs: Option<Instant>,
    /// The tests nextest named, by its binary id, with their own times: none for a test that
    /// didn't pass.
    nextest: BTreeMap<String, BTreeMap<String, Option<u64>>>,
    nextest_failed: bool,
    nextest_began: Option<Instant>,
    /// When nextest ended a run of all the tests it started, and how many tests there are, with
    /// those it skipped, if it said.
    nextest_ended: Option<(Instant, Option<usize>)>,
    /// In the output of the failed tests, which can hold any line.
    failures: bool,
    /// A harness's lines came inside another's: which said what isn't known.
    mixed: bool,
}

/// What names a test binary in a runner's output.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    /// Its root file in its package, and for unit tests its program's name without the hash.
    Cargo {
        file: String,
        program: Option<String>,
    },
    /// Nextest's binary id: `app`, `app::api` or `app::bin/tool`.
    Nextest(String),
}

/// What the test harness of one binary said.
#[derive(Debug)]
struct Harness {
    began: Instant,
    /// How many tests it said it runs.
    tests: usize,
    /// The tests it named, and when each finished (none for an ignored one).
    named: BTreeMap<String, Option<Instant>>,
    /// Those of them that failed.
    failed: BTreeSet<String>,
    result: Option<HarnessResult>,
}

/// A harness's last line: `ok. 3 passed; 0 failed; 1 ignored; 0 measured; 2 filtered out;
/// finished in 1.20s`.
#[derive(Debug)]
struct HarnessResult {
    at: Instant,
    /// Tests that passed, failed or were measured.
    ran: usize,
    ignored: usize,
    filtered: usize,
    millis: u64,
}

impl HarnessResult {
    fn parse(text: &str, at: Instant) -> Option<Self> {
        let (_, counts) = text.split_once(". ")?;
        let mut parts = counts.split("; ");
        let mut count = |what: &str| -> Option<usize> {
            parts.next()?.strip_suffix(what)?.trim_end().parse().ok()
        };
        let (passed, failed) = (count("passed")?, count("failed")?);
        let (ignored, measured) = (count("ignored")?, count("measured")?);
        let filtered = count("filtered out")?;
        Some(Self {
            at,
            ran: passed.checked_add(failed)?.checked_add(measured)?,
            ignored,
            filtered,
            millis: seconds(parts.next()?.strip_prefix("finished in ")?)?,
        })
    }
}

/// `1.20s` in milliseconds.
fn seconds(text: &str) -> Option<u64> {
    let seconds: f64 = text.trim().strip_suffix('s')?.parse().ok()?;
    let time = Duration::try_from_secs_f64(seconds).ok()?;
    u64::try_from(time.as_millis()).ok()
}

fn millis_between(from: Instant, to: Instant) -> u64 {
    u64::try_from(to.saturating_duration_since(from).as_millis()).unwrap_or(u64::MAX)
}

impl TestOutput {
    fn line(&mut self, line: &str, at: Instant) {
        let text = line.trim();
        let open = self.harnesses.last_mut().filter(|h| h.result.is_none());
        if let Some(result) = text.strip_prefix("test result: ") {
            self.failures = false;
            match (open, HarnessResult::parse(result, at)) {
                (Some(harness), Some(result)) => harness.result = Some(result),
                _ => self.mixed = true,
            }
        } else if self.failures {
        } else if text == "failures:" {
            self.failures = open.is_some();
        } else if let Some(count) = text
            .strip_prefix("running ")
            .and_then(|rest| rest.strip_suffix(" tests").or(rest.strip_suffix(" test")))
            .and_then(|count| count.parse().ok())
        {
            self.mixed |= open.is_some();
            self.harnesses.push(Harness {
                began: at,
                tests: count,
                named: BTreeMap::new(),
                failed: BTreeSet::new(),
                result: None,
            });
        } else if let Some((name, outcome)) = text
            .strip_prefix("test ")
            .and_then(|rest| rest.split_once(" ... "))
        {
            if let Some(harness) = open {
                let name = name.strip_suffix(" - should panic").unwrap_or(name);
                let finished = (!outcome.starts_with("ignored")).then_some(at);
                if outcome.starts_with("FAILED") {
                    harness.failed.insert(name.to_owned());
                }
                harness.named.insert(name.to_owned(), finished);
            }
        } else if let Some(ran) = text.strip_prefix("Running ") {
            if let Some(source) = Source::cargo(ran) {
                self.binaries.push((source, at));
            }
        } else if text.starts_with("Doc-tests ") {
            self.docs.get_or_insert(at);
        } else {
            self.nextest_line(text, at);
        }
    }

    /// Nextest's lines: `Starting 3 tests across 2 binaries`, `PASS [   0.004s] (1/3) app
    /// tests::adds`, `Summary [   0.010s] 3 tests run: 3 passed, 0 skipped`.
    fn nextest_line(&mut self, text: &str, at: Instant) {
        let Some((status, rest)) = text.split_once(' ') else {
            return;
        };
        if status == "Starting" && rest.contains(" across ") {
            self.nextest_began.get_or_insert(at);
            return;
        }
        if self.nextest_began.is_none() {
            return;
        }
        let Some((time, rest)) = rest
            .split_once('[')
            .and_then(|(_, rest)| rest.split_once(']'))
        else {
            return;
        };
        let rest = rest.trim_start();
        match status {
            "Summary" => {
                let ran = rest
                    .split_once(' ')
                    .and_then(|(ran, _)| ran.parse::<usize>().ok());
                let skipped = rest
                    .rsplit_once(", ")
                    .and_then(|(_, last)| last.strip_suffix(" skipped")?.parse::<usize>().ok());
                self.nextest_ended =
                    ran.map(|ran| (at, skipped.and_then(|skipped| ran.checked_add(skipped))));
            }
            _ => {
                let passed = matches!(status, "PASS" | "FLAKY" | "LEAK");
                // Its time says how soon it failed or was stopped, not how long it takes.
                let failed =
                    matches!(status, "FAIL" | "TIMEOUT" | "ABORT") || status.starts_with("SIG");
                if !passed && !failed && status != "SKIP" {
                    return;
                }
                let rest = match rest.strip_prefix('(') {
                    Some(counted) => counted.split_once(')').map_or("", |(_, rest)| rest),
                    None => rest,
                };
                let words: Vec<&str> = rest.split_whitespace().collect();
                let took = seconds(time).filter(|_| passed);
                if let [binary, name] = words.as_slice()
                    && took.is_some() == passed
                {
                    self.nextest_failed |= failed;
                    let tests = self.nextest.entry((*binary).to_owned()).or_default();
                    let known = tests.entry((*name).to_owned()).or_default();
                    *known = took.or(*known);
                }
            }
        }
    }

    /// The times the output said, of a run in the package in the folder `package` (None: in any
    /// of the folder's). `stopped` is when the check's time limit stopped it, if it did. The
    /// harness ran `threads` tests at the same time.
    pub(crate) fn times(
        self,
        package: Option<&str>,
        stopped: Option<Instant>,
        threads: usize,
    ) -> Times {
        let mut times = Times {
            at_least: stopped.is_some(),
            failed: self.nextest_failed || self.harnesses.iter().any(|h| !h.failed.is_empty()),
            ..Times::default()
        };
        let mut add = |source, time, all_named, tests| {
            let run = BinaryRun {
                name: String::new(),
                time,
                all_named,
                tests,
            };
            times
                .binaries
                .push((package.map(str::to_owned), source, run));
        };
        if let Some(began) = self.nextest_began {
            // It doesn't name the tests it skips, nor say which binary holds them.
            let named: usize = self.nextest.values().map(BTreeMap::len).sum();
            let all_named = self
                .nextest_ended
                .is_some_and(|(_, tests)| tests == Some(named));
            for (binary, tests) in self.nextest {
                let tests = tests.into_iter();
                let tests = tests.map(|(name, millis)| (name, millis.map(Took::Itself)));
                add(Source::Nextest(binary), None, all_named, tests.collect());
            }
            match stopped.or(self.nextest_ended.map(|(at, _)| at)) {
                Some(ended) => times.millis = millis_between(began, ended),
                None => times.unread = true,
            }
            return times;
        }
        let ran = self.binaries.len();
        // More harnesses than binaries are the documentation's, which run last.
        let paired = self.harnesses.len() == ran || (self.docs.is_some() && ran > 0);
        if self.mixed || !paired || ran == 0 || self.harnesses.len() < ran {
            times.unread = true;
            return times;
        }
        let first = self.binaries[0].1;
        let mut ended = first;
        let mut unread = false;
        for ((source, started), harness) in self.binaries.into_iter().zip(self.harnesses) {
            let named = harness.named.len();
            // The two streams are read apart, so either line can come first.
            let started = started.min(harness.began);
            let (time, longest) = match (&harness.result, stopped) {
                (Some(result), _)
                    if result.ran + result.ignored == harness.tests && named == harness.tests =>
                {
                    ended = result.at;
                    let time = BinaryTime {
                        millis: result.millis,
                        tests: result.ran,
                        whole: result.filtered == 0,
                        ..BinaryTime::default()
                    };
                    // The harness rounds its time to a hundredth of a second.
                    (time, result.millis.saturating_add(10))
                }
                (None, Some(stopped)) if named <= harness.tests => {
                    let time = BinaryTime {
                        millis: millis_between(harness.began, stopped),
                        tests: harness.tests,
                        at_least: true,
                        ..BinaryTime::default()
                    };
                    (time, u64::MAX)
                }
                _ => {
                    unread = true;
                    continue;
                }
            };
            let whole = time.whole;
            let mut tests = own_times(harness.named, started, threads, longest);
            // How soon a test failed isn't how long it takes.
            tests.extend(harness.failed.into_iter().map(|name| (name, None)));
            add(source, Some(time), whole, tests);
        }
        // Stopped in the documentation's tests, its binaries had all ended.
        times.at_least &= self.docs.is_none();
        if let Some(stopped) = stopped.filter(|_| times.at_least) {
            ended = stopped;
        }
        times.millis = millis_between(first, ended);
        times.unread = unread;
        times
    }
}

/// The most each test of a harness that started at `started` can have taken, from when the
/// tests it `named` finished (none for an ignored one), and at most `longest`. The harness
/// starts them by name, each once one of its `threads` is free: the test at place `n` starts
/// after `n + 1 - threads` of them have finished. In a run that was stopped, those that hadn't
/// finished only make a test's place earlier, so it still took at most this.
fn own_times(
    named: BTreeMap<String, Option<Instant>>,
    started: Instant,
    threads: usize,
    longest: u64,
) -> BTreeMap<String, Option<Took>> {
    let mut finishes: Vec<Instant> = named.values().flatten().copied().collect();
    finishes.sort_unstable();
    let mut place = 0usize;
    named
        .into_iter()
        .map(|(name, finished)| {
            let took = finished.map(|at| {
                let free = place.checked_sub(threads.max(1)).map(|n| finishes[n]);
                place += 1;
                millis_between(free.unwrap_or(started), at).min(longest)
            });
            (name, took.map(Took::Within))
        })
        .collect()
}

impl Source {
    /// The binary of cargo's line `Running unittests src/lib.rs (target/debug/deps/app-1f…)` or
    /// `Running tests/api.rs (…)`, after `Running `.
    fn cargo(text: &str) -> Option<Self> {
        let (file, program) = text.strip_suffix(')')?.rsplit_once(" (")?;
        let program = program.rsplit(['/', '\\']).next()?;
        let program = program.strip_suffix(".exe").unwrap_or(program);
        let program = match program.rsplit_once('-') {
            Some((name, hash)) if hash.bytes().all(|b| b.is_ascii_hexdigit()) => name,
            _ => program,
        };
        let unit = file.strip_prefix("unittests ");
        let file = unit.unwrap_or(file).replace('\\', "/");
        let inside = file.ends_with(".rs")
            && !file.starts_with('/')
            && !file.contains(':')
            && !file.split('/').any(|part| part == "..");
        inside.then(|| Self::Cargo {
            file,
            program: unit.map(|_| program.to_owned()),
        })
    }

    /// The binary's root file in the folder `dir`, whose packages are `packages`, as (folder,
    /// name). None when more than one could be it.
    fn file(
        &self,
        dir: &Path,
        package: Option<&str>,
        packages: &[(String, String)],
    ) -> Option<String> {
        let within = |folder: &str, file: &str| {
            let path = if folder.is_empty() {
                file.to_owned()
            } else {
                format!("{folder}/{file}")
            };
            dir.join(&path).is_file().then_some(path)
        };
        let (found, named): (Vec<String>, Vec<String>) = match self {
            Self::Cargo { file, .. } if package.is_some() => {
                (within(package?, file).into_iter().collect(), Vec::new())
            }
            Self::Cargo { file, program } => {
                let found: Vec<(String, &String)> = packages
                    .iter()
                    .filter_map(|(folder, name)| Some((within(folder, file)?, name)))
                    .collect();
                let named = found
                    .iter()
                    .filter(|(_, name)| program.as_deref() == Some(&name.replace('-', "_")))
                    .map(|(path, _)| path.clone())
                    .collect();
                (found.into_iter().map(|(path, _)| path).collect(), named)
            }
            Self::Nextest(id) => {
                let (name, target) = id.split_once("::").unwrap_or((id, ""));
                let files = |folder: &str| match target.split_once('/') {
                    None if target.is_empty() => vec!["src/lib.rs".to_owned()],
                    None => vec![
                        format!("tests/{target}.rs"),
                        format!("tests/{target}/main.rs"),
                    ],
                    Some(("bin", bin)) => {
                        let manifest = dir.join(folder).join("Cargo.toml");
                        let manifest = std::fs::read_to_string(manifest).unwrap_or_default();
                        program_files(&manifest, name, bin)
                    }
                    Some(_) => Vec::new(),
                };
                let found = packages
                    .iter()
                    .filter(|(_, package)| package == name)
                    .filter_map(|(folder, _)| {
                        files(folder).iter().find_map(|file| within(folder, file))
                    })
                    .collect();
                (found, Vec::new())
            }
        };
        match (found.as_slice(), named.as_slice()) {
            ([one], _) | (_, [one]) => Some(one.clone()),
            _ => None,
        }
    }
}

/// How long the tests of a check's runs took, as their outputs said.
#[derive(Debug, Default)]
pub(crate) struct Times {
    /// How long the binaries ran on the clock.
    millis: u64,
    at_least: bool,
    /// A test failed.
    failed: bool,
    /// Some output didn't say which binaries ran, so `binaries` may leave some out.
    unread: bool,
    /// The tests of a run of check changed ([`selection_id`]).
    selection: Option<String>,
    /// Each binary's package's folder, if known, what names it, and its times.
    binaries: Vec<(Option<String>, Source, BinaryRun)>,
}

impl Times {
    fn add(&mut self, more: Self) {
        self.millis = self.millis.saturating_add(more.millis);
        self.at_least |= more.at_least;
        self.failed |= more.failed;
        self.unread |= more.unread;
        self.binaries.extend(more.binaries);
    }

    /// Whether the time limit stopped a run of a known selection, which counts even when its
    /// output didn't say what ran.
    fn stopped_selection(&self) -> bool {
        self.at_least && self.selection.is_some()
    }

    /// The times as a run of `check` in the folder `dir`, by the binaries' root files there.
    fn run(self, check: &str, dir: &Path) -> TestRun {
        let known = |(package, source, _): &(Option<String>, Source, BinaryRun)| {
            package.is_some() && matches!(source, Source::Cargo { .. })
        };
        let packages = if self.binaries.iter().all(known) {
            Vec::new()
        } else {
            packages(dir)
        };
        let stopped_selection = self.stopped_selection();
        let mut unread = self.unread;
        let mut binaries = Vec::new();
        for (package, source, run) in self.binaries {
            match source.file(dir, package.as_deref(), &packages) {
                Some(name) => binaries.push(BinaryRun { name, ..run }),
                None => unread = true,
            }
        }
        let mut names: Vec<String> = binaries.iter().map(|b| b.name.clone()).collect();
        names.sort_unstable();
        names.dedup();
        let known = !unread && !names.is_empty();
        // Several commands can run one binary, a share of its tests each.
        let mut took: BTreeMap<&str, u64> = BTreeMap::new();
        for binary in &binaries {
            let sum = took.entry(&binary.name).or_default();
            *sum = sum.saturating_add(binary.time.as_ref().map_or(0, |time| time.millis));
        }
        let longest = took
            .into_iter()
            .max_by_key(|(_, millis)| *millis)
            .filter(|(_, millis)| known && *millis > 0)
            .map(|(name, _)| name.to_owned());
        let check = (known || stopped_selection).then(|| CheckTime {
            check: check.to_owned(),
            millis: self.millis,
            // None when it doesn't know them all: it is no run of just those it knows.
            binaries: if known { names } else { Vec::new() },
            at_least: self.at_least,
            failed: self.failed,
            selection: self.selection,
            longest,
            ..CheckTime::default()
        });
        TestRun { check, binaries }
    }
}

/// The packages in the folder `dir`, besides those in hidden folders, `target` and
/// `node_modules`: each one's folder in it (empty for itself) and its name.
fn packages(dir: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut folders = vec![String::new()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(dir.join(&folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let (Ok(kind), Some(name)) = (entry.file_type(), file_name.to_str()) else {
                continue;
            };
            if kind.is_dir() {
                if name.starts_with('.') || name == "target" || name == "node_modules" {
                    continue;
                }
                folders.push(if folder.is_empty() {
                    name.to_owned()
                } else {
                    format!("{folder}/{name}")
                });
            } else if name == "Cargo.toml"
                && let Ok(text) = std::fs::read_to_string(entry.path())
                && let Some(package) = package_name(&text)
            {
                found.push((folder.clone(), package));
            }
        }
    }
    found
}

/// The name in the `[package]` table of a `Cargo.toml`.
fn package_name(manifest: &str) -> Option<String> {
    manifest
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[package]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| toml_string(line, "name"))
        .map(str::to_owned)
}

/// The string that `line` of a TOML file gives `key`.
fn toml_string<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let (name, value) = line.split_once('=')?;
    let value = value.trim();
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let text = value[1..].split_once(quote)?.0;
    (name.trim() == key).then_some(text)
}

/// The files in the folder of `package` that can be the root of its program `bin`: the `path`
/// its `[[bin]]` table in the package's `manifest` gives, or else where Cargo looks for it.
/// Only the program named like the package can be `src/main.rs` without saying so.
fn program_files(manifest: &str, package: &str, bin: &str) -> Vec<String> {
    let mut tables: Vec<(Option<&str>, Option<&str>)> = Vec::new();
    let mut in_table = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_table = line.split('#').next().map(str::trim) == Some("[[bin]]");
            if in_table {
                tables.push((None, None));
            }
        } else if let Some((name, path)) = tables.last_mut().filter(|_| in_table) {
            *name = name.or(toml_string(line, "name"));
            *path = path.or(toml_string(line, "path"));
        }
    }
    let table = tables.iter().find(|(name, _)| *name == Some(bin));
    if let Some((_, Some(path))) = table {
        let path = path.replace('\\', "/");
        return vec![path.strip_prefix("./").unwrap_or(&path).to_owned()];
    }
    let mut files = vec![
        format!("src/bin/{bin}.rs"),
        format!("src/bin/{bin}/main.rs"),
    ];
    if bin == package {
        files.push("src/main.rs".to_owned());
    }
    files
}

/// Reads the lines a check sends to the sender returned, as they come, and sends them on to
/// `live`. Its reading ends once the sender is dropped, as when the check's run is cancelled.
pub(crate) fn read_tests(
    live: Option<UnboundedSender<String>>,
) -> (UnboundedSender<String>, JoinHandle<TestOutput>) {
    let (sender, mut lines) = tokio::sync::mpsc::unbounded_channel::<String>();
    let output = tokio::spawn(async move {
        let mut output = TestOutput::default();
        while let Some(text) = lines.recv().await {
            let at = Instant::now();
            for line in text.lines() {
                output.line(line, at);
            }
            if let Some(live) = &live {
                let _ = live.send(text);
            }
        }
        output
    });
    (sender, output)
}

/// Keeps `times`, of a run of `check` in the folder `dir`, in the Proofkin home `home`. A
/// failure only goes to the log: it never fails the check. Only a run of the whole suite drops
/// the binaries whose file is gone: a file missing where check changed ran can be on another
/// branch, whose worktree shares these times.
pub(crate) async fn record_times(home: &Path, check: &str, dir: &Path, times: Times) {
    // Unit tests run with the account's own home, whose times aren't theirs to change.
    #[cfg(test)]
    if crate::profile::data_root().is_ok_and(|own| own == home) {
        return;
    }
    if times.binaries.is_empty() && !times.stopped_selection() {
        return;
    }
    let folder = times_folder(dir).await;
    let (home, check, dir) = (home.to_owned(), check.to_owned(), dir.to_owned());
    let recorded = tokio::task::spawn_blocking(move || {
        let run = times.run(&check, &dir);
        if run.binaries.is_empty() && run.check.is_none() {
            return Ok(());
        }
        let suite = check != CHANGED;
        TestTimes::record(&home, &folder, run, |file| {
            !suite || dir.join(file).is_file()
        })
    })
    .await;
    if let Err(error) = recorded.map_err(anyhow::Error::from).flatten() {
        eprintln!("could not record how long the tests took: {error:#}");
    }
}

/// What [`TestTimes`] are kept by for the folder `dir`: its repository and its path there, so
/// that every worktree of the repository shares them. For a folder in no repository, its path.
pub async fn times_folder(dir: &Path) -> String {
    let args = ["rev-parse", "--git-common-dir", "--show-prefix"];
    let said = tokio::time::timeout(Duration::from_secs(10), git(dir, &args)).await;
    let (folder, prefix) = match &said {
        Ok(Ok(said)) => {
            let mut lines = said.lines();
            let common = lines.next().unwrap_or_default();
            (dir.join(common), lines.next().unwrap_or_default())
        }
        _ => (dir.to_owned(), ""),
    };
    let folder = std::fs::canonicalize(&folder).unwrap_or(folder);
    format!("{}|{}", folder.display(), prefix.trim_end_matches('/'))
}

/// The `cargo test` commands that run `names` of `unit`, each short enough for any shell:
/// `--exact`, so a name runs only the test of that name.
fn commands(unit: &Unit, names: &[&str], locked: bool) -> Vec<String> {
    let head = command_head(unit, locked);
    batches(unit, names, locked)
        .into_iter()
        .map(|names| format!("{head} {}", names.join(" ")))
        .collect()
}

/// What each command of [`commands`] starts with, before the names of its tests.
fn command_head(unit: &Unit, locked: bool) -> String {
    let mut head = "cargo test".to_owned();
    if locked {
        head += " --locked";
    }
    if !unit.package.is_empty() {
        head += &format!(" --manifest-path \"{}/Cargo.toml\"", unit.package);
    }
    head + &format!(" {} -- --exact", unit.target.args())
}

/// The tests, of `names`, that each command of [`commands`] runs.
fn batches<'a>(unit: &Unit, names: &[&'a str], locked: bool) -> Vec<Vec<&'a str>> {
    let head = command_head(unit, locked).len();
    let mut batches = Vec::new();
    let mut batch: Vec<&str> = Vec::new();
    let mut len = head;
    for name in names {
        if len + name.len() + 1 > MAX_COMMAND && !batch.is_empty() {
            batches.push(std::mem::take(&mut batch));
            len = head;
        }
        len += name.len() + 1;
        batch.push(name);
    }
    batches.push(batch);
    batches
}

/// The commit a step started from, and where to check a failing test on it: the folder's
/// path in its checkout (empty: its root), its repository, and the folder its checkouts for
/// checks go in.
pub struct Start<'a> {
    pub commit: &'a str,
    pub prefix: &'a Path,
    pub repo: &'a Path,
    pub root: &'a Path,
    /// A commit whose change this check passed on, which `commit` may since have been merged
    /// into: if that merge is all that is new, the check selects from what it changed, where
    /// the pull request's CI runs the other tests.
    pub passed: Option<&'a str>,
}

// Different Cargo targets can list the same test name.
type Outcomes = BTreeMap<Unit, BTreeMap<String, Outcome>>;

fn outcome(results: &Outcomes, test: &Selected) -> Option<Outcome> {
    results.get(&test.unit)?.get(&test.name).copied()
}

/// What the runs of some tests found.
struct Ran {
    outcomes: Outcomes,
    /// The end of the output of each run that failed, with its command.
    failed_runs: Vec<String>,
    /// A run that failed without saying which tests failed (a build error, say).
    unexplained: bool,
    /// Why the runs stopped before they finished (a timeout, or the machine), if they did.
    stopped: Option<CheckResult>,
    times: Times,
}

/// A build a second tool call arrived during. Only that call can use it; there is no
/// cache across edits. Cargo still checks freshness on every listing and exact run.
#[derive(Clone)]
pub(crate) struct Build {
    pub(crate) began: Instant,
    pub(crate) ended: Instant,
    dir: PathBuf,
    command: Vec<String>,
    targets: Vec<Target>,
    result: CheckResult,
}

/// Build and test process times, not time in the machine's check queue.
#[derive(Default)]
pub(crate) struct Builds {
    pub(crate) completed: Vec<Build>,
    pub(crate) waited: Option<(Duration, Build)>,
    pub(crate) reused: bool,
    pub(crate) build_ms: u64,
    pub(crate) run_ms: u64,
    pub(crate) slot_wait: Option<Duration>,
}

impl Builds {
    pub(crate) fn record_run(&mut self, output: &str, millis: u64, waited: Option<Duration>) {
        let (build, run) = crate::llm::timing::check_split(output, millis).unwrap_or((0, millis));
        self.build_ms += build;
        self.run_ms += run;
        self.add_wait(waited);
    }

    /// A build-only folder check (such as clippy) can also hold up a queued call. It
    /// doesn't build test targets, so never substitute it for a test build.
    pub(crate) fn record_check(
        &mut self,
        dir: &Path,
        began: Instant,
        result: &CheckResult,
        waited: Option<Duration>,
    ) {
        use crate::llm::timing::{ShellClass, shell_class};
        if shell_class(&result.command) == ShellClass::Build {
            self.build_ms += result.millis;
            self.add_wait(waited);
            self.completed.push(Build {
                began,
                ended: Instant::now(),
                dir: dir.to_owned(),
                command: vec![result.command.clone()],
                targets: Vec::new(),
                result: result.clone(),
            });
        } else {
            self.record_run(&result.output, result.millis, waited);
        }
    }

    fn add_wait(&mut self, waited: Option<Duration>) {
        if let Some(waited) = waited {
            *self.slot_wait.get_or_insert(Duration::ZERO) += waited;
        }
    }

    /// Build all requested targets together, before any target lists or runs its tests.
    /// No targets means the command's default selection (an unqualified test name).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn build(
        &mut self,
        slots: Result<&CheckSlots, &anyhow::Error>,
        name: &str,
        dir: &Path,
        env: &[(String, String)],
        command: &[String],
        targets: &[Target],
        timeout: Duration,
        progress: &mut impl FnMut(CheckProgress),
    ) -> CheckResult {
        let mut missing = targets.to_vec();
        if let Some((_, previous)) = &self.waited
            && previous.dir == dir
            && previous.command == command
            && previous.result.passed
        {
            if !targets.is_empty() {
                missing.retain(|target| {
                    !previous.targets.is_empty() && !previous.targets.contains(target)
                });
                self.reused |= missing.len() < targets.len();
            }
            if previous.targets == targets || (!targets.is_empty() && missing.is_empty()) {
                self.reused = true;
                progress(CheckProgress::Starting);
                let mut result = previous.result.clone();
                result.name = name.to_owned();
                return result;
            }
        }
        let argv = build_argv(command, &missing);
        let text = argv.join(" ");
        let options = CheckOptions {
            env: env.to_vec(),
            program: Some(argv),
            ..Default::default()
        };
        let mut began = None;
        let (result, waited) = crate::evidence::run_check_options(
            slots,
            name,
            &text,
            dir,
            timeout,
            &options,
            |state| {
                if matches!(state, CheckProgress::Starting) {
                    began = Some(Instant::now());
                }
                progress(state);
            },
        )
        .await;
        self.add_wait(waited);
        self.build_ms += result.millis;
        if let Some(began) = began {
            self.completed.push(Build {
                began,
                ended: Instant::now(),
                dir: dir.to_owned(),
                command: command.to_vec(),
                targets: missing,
                result: result.clone(),
            });
        }
        result
    }
}

/// Build all the selected test binaries together. The claims gate runs Cargo's default
/// selection, so it needs no target filters.
pub(crate) fn build_argv(command: &[String], targets: &[Target]) -> Vec<String> {
    let mut argv = command.to_vec();
    argv.extend(targets.iter().flat_map(Target::arguments));
    argv.push("--no-run".to_owned());
    argv
}

/// How check changed's runs are limited: its builds of the test binaries and its tests each
/// get their own time, so a slow build on a loaded machine doesn't cut the tests' time (#3365).
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// The longest one build of the test binaries may take, so one that hangs still stops.
    build: Duration,
    /// How long the tests may take, from the check's start, not counting its builds.
    tests: Duration,
}

/// What a check changed run that timed out says, with the part that timed out (`part`, such
/// as [`BUILDING`]) after its time: "timed out after 776s running the tests". Other results
/// stay as they are.
fn timed_out_while(mut result: CheckResult, part: &str) -> CheckResult {
    if timed_out(&result) {
        result.output = format!("{} {part}", result.output.trim());
    }
    result
}

/// Whether the time limit stopped a check changed run with this result.
fn timed_out(result: &CheckResult) -> bool {
    let timed_out = format!("check {CHANGED} timed out after ");
    result
        .stop_reason()
        .is_some_and(|why| why.starts_with(&timed_out))
}

pub(crate) const BUILDING: &str = "building the tests";
pub(crate) const RUNNING: &str = "running the tests";

/// Runs `tests` in `dir`, by unit, with the environment variables `env`. It first builds
/// their test binaries, each build for at most `build`, and moves the tests' deadline `until`
/// on by the time the builds took; the tests then run until `until`.
#[allow(clippy::too_many_arguments)]
async fn run_tests(
    slots: Result<&CheckSlots, &anyhow::Error>,
    dir: &Path,
    tests: &[&Selected],
    env: &[(String, String)],
    build: Duration,
    until: &mut Instant,
    builds: &mut Builds,
    progress: &mut impl FnMut(CheckProgress),
) -> Ran {
    let locked = dir.join("Cargo.lock").is_file();
    let threads = test_threads(env);
    let by_unit = by_unit(tests.iter().copied());
    let mut ran = Ran {
        outcomes: BTreeMap::new(),
        failed_runs: Vec::new(),
        unexplained: false,
        stopped: None,
        times: Times::default(),
    };
    let mut by_package: BTreeMap<&str, Vec<Target>> = BTreeMap::new();
    for unit in by_unit.keys() {
        by_package
            .entry(&unit.package)
            .or_default()
            .push(unit.target.clone());
    }
    // A package whose build failed runs none of its tests: they would only fail the same way.
    let mut unbuilt: Vec<&str> = Vec::new();
    for (package, targets) in by_package {
        let mut command = vec!["cargo".to_owned(), "test".to_owned()];
        if locked {
            command.push("--locked".to_owned());
        }
        if !package.is_empty() {
            command.extend([
                "--manifest-path".to_owned(),
                format!("{package}/Cargo.toml"),
            ]);
        }
        // Split only for command-line limits, never just because a target changed.
        let mut rest = targets.as_slice();
        while !rest.is_empty() {
            let mut len = command.join(" ").len() + " --no-run".len();
            let count = rest
                .iter()
                .take_while(|t| {
                    len += t.args().len() + 1;
                    len <= MAX_COMMAND
                })
                .count()
                .max(1);
            let (batch, remaining) = rest.split_at(count);
            rest = remaining;
            let began = Instant::now();
            let result = builds
                .build(slots, CHANGED, dir, env, &command, batch, build, progress)
                .await;
            *until += began.elapsed();
            if result.stop_reason().is_some() {
                ran.stopped = Some(timed_out_while(result, BUILDING));
                return ran;
            }
            if !result.passed {
                ran.unexplained = true;
                // The other packages' tests are no run of the whole selection.
                ran.times.unread = true;
                ran.failed_runs.push(format!(
                    "$ {}\n{}",
                    result.command,
                    crate::evidence::tail(&result.output, RUN_KEPT)
                ));
                unbuilt.push(package);
                break;
            }
        }
    }
    for (unit, names) in by_unit {
        if unbuilt.contains(&unit.package.as_str()) {
            continue;
        }
        for command in commands(unit, &names, locked) {
            let left = until
                .saturating_duration_since(Instant::now())
                .max(Duration::from_secs(1));
            // Its lines as they come, so a run that times out still says how the tests it
            // finished went: a test that failed before another hung fails the check (#3365).
            let (live, mut lines) = tokio::sync::mpsc::unbounded_channel();
            let (live, output) = read_tests(Some(live));
            let options = crate::evidence::CheckOptions {
                env: env.to_vec(),
                live: Some(live),
                ..Default::default()
            };
            let mut began = Instant::now();
            let (result, waited) = crate::evidence::run_check_options(
                slots,
                CHANGED,
                &command,
                dir,
                left,
                &options,
                |state| {
                    if matches!(state, CheckProgress::Starting) {
                        began = Instant::now();
                    }
                    progress(state);
                },
            )
            .await;
            // The reader ends, and has sent every line on, once nothing can send it more.
            drop(options);
            let output = output.await.unwrap_or_default();
            let timed_out = timed_out(&result);
            if timed_out || result.stop_reason().is_none() {
                let stopped = timed_out.then(|| began + left);
                let mut times = output.times(Some(&unit.package), stopped, threads);
                if let Some(stopped) = stopped.filter(|_| times.unread) {
                    times.millis = millis_between(began, stopped);
                }
                ran.times.add(times);
            } else {
                ran.times.unread = true;
            }
            // Even a completed batch can have more test lines than the saved tail.
            let mut said = String::new();
            while let Ok(line) = lines.try_recv() {
                said += &line;
            }
            builds.record_run(&said, result.millis, waited);
            let found = outcomes(&said);
            if result.stop_reason().is_some() {
                if found.values().any(|o| *o == Outcome::Failed) {
                    ran.failed_runs.push(format!(
                        "$ {command}\n{}",
                        crate::evidence::tail(&said, RUN_KEPT)
                    ));
                }
                ran.outcomes.entry(unit.clone()).or_default().extend(found);
                ran.stopped = Some(timed_out_while(result, RUNNING));
                return ran;
            }
            if !result.passed {
                ran.unexplained |= !found.values().any(|o| *o == Outcome::Failed);
                ran.failed_runs.push(format!(
                    "$ {command}\n{}",
                    crate::evidence::tail(&result.output, RUN_KEPT)
                ));
            }
            ran.outcomes.entry(unit.clone()).or_default().extend(found);
        }
    }
    ran
}

/// Runs `tests` as [`run_tests`] does, and each that the harness of its target doesn't have, or
/// has by a name that another file's test can have too ([`Selected::shared`]), in the next target
/// that may hold it ([`Selected::others`]). Also gives the tests as they ran: each in every target
/// whose harness has it, or else in the last one tried.
#[allow(clippy::too_many_arguments)]
async fn run_where_found(
    slots: Result<&CheckSlots, &anyhow::Error>,
    dir: &Path,
    tests: Vec<Selected>,
    env: &[(String, String)],
    build: Duration,
    until: &mut Instant,
    builds: &mut Builds,
    progress: &mut impl FnMut(CheckProgress),
) -> (Ran, Vec<Selected>) {
    let all: Vec<&Selected> = tests.iter().collect();
    let mut ran = run_tests(slots, dir, &all, env, build, until, builds, progress).await;
    // For each of `tests`, where it ran.
    let mut held: Vec<Vec<Selected>> = vec![Vec::new(); tests.len()];
    let mut trying: Vec<(usize, Selected)> = tests.into_iter().enumerate().collect();
    loop {
        let go_on = ran.stopped.is_none() && !ran.unexplained;
        let mut again = Vec::new();
        for (index, mut test) in trying {
            let found = outcome(&ran.outcomes, &test).is_some();
            let more = go_on && (!found || test.shared) && !test.others.is_empty();
            if more {
                let (target, name, shared) = test.others.remove(0);
                let package = test.unit.package.clone();
                let next = Selected {
                    unit: Unit { package, target },
                    name,
                    added: test.added,
                    shared,
                    others: std::mem::take(&mut test.others),
                };
                again.push((index, next));
            }
            if found || (!more && held[index].is_empty()) {
                // The one that ran may be the other file's, which can fail without the change.
                test.added &= !test.shared;
                held[index].push(test);
            }
        }
        if again.is_empty() {
            return (ran, held.into_iter().flatten().collect());
        }
        trying = again;
        let now: Vec<&Selected> = trying.iter().map(|(_, test)| test).collect();
        let more = run_tests(slots, dir, &now, env, build, until, builds, progress).await;
        for (unit, found) in more.outcomes {
            ran.outcomes.entry(unit).or_default().extend(found);
        }
        ran.failed_runs.extend(more.failed_runs);
        ran.unexplained = more.unexplained;
        ran.stopped = more.stopped;
        ran.times.add(more.times);
    }
}

/// Runs the `changed` check in the step's folder `dir`: the tests its change adds or edits
/// since the commit it started from (`start`), and the unit tests of the source files it
/// changes (see [`select`]), with the environment variables `env`. Its tests may take
/// `timeout`, not counting the build of their test binaries, which has a limit of `timeout`
/// of its own (#3365). A test that fails and was on that commit is run there too; one that
/// fails there as well doesn't fail the check, which names it. Passes, saying so, when there is
/// nothing to run, and, with `ci` (the step's work goes to a pull request whose CI runs the
/// folder's tests), when it leaves the tests to that CI (see [`choose`]). Where it passed on
/// the same change before the base was merged in ([`Start::passed`]), it runs with `ci` only
/// the tests that merge affects, and says so.
pub(crate) async fn run(
    dir: &Path,
    start: Option<Start<'_>>,
    ci: bool,
    timeout: Duration,
    env: &[(String, String)],
    progress: impl FnMut(CheckProgress),
) -> CheckResult {
    let slots = CheckSlots::for_user();
    run_reporting(
        slots.as_ref(),
        dir,
        start,
        ci,
        timeout,
        env,
        &mut Builds::default(),
        progress,
    )
    .await
    .0
}

/// Runs the `changed` check as [`run`] does, and says what of its selection it didn't run
/// while it ran the rest, which the model's checks tool names (#2790).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_reporting(
    slots: Result<&CheckSlots, &anyhow::Error>,
    dir: &Path,
    start: Option<Start<'_>>,
    ci: bool,
    timeout: Duration,
    env: &[(String, String)],
    builds: &mut Builds,
    mut progress: impl FnMut(CheckProgress),
) -> (CheckResult, Skipped) {
    let limits = Limits {
        build: timeout,
        tests: timeout,
    };
    let toolchain = crate::toolchain::Versions::probe(dir, "", env).await;
    let (mut result, skipped) =
        run_limited(slots, dir, start, ci, limits, env, builds, &mut progress).await;
    result.toolchain = toolchain;
    (result, skipped)
}

/// Runs the `changed` check as [`run_reporting`] does, within `limits`.
#[allow(clippy::too_many_arguments)]
async fn run_limited(
    slots: Result<&CheckSlots, &anyhow::Error>,
    dir: &Path,
    start: Option<Start<'_>>,
    ci: bool,
    limits: Limits,
    env: &[(String, String)],
    builds: &mut Builds,
    mut progress: impl FnMut(CheckProgress),
) -> (CheckResult, Skipped) {
    let started = Instant::now();
    // The builds of the test binaries move it on by the time they take.
    let mut until = started + limits.tests;
    let done = |passed: bool, output: String| CheckResult {
        name: CHANGED.to_owned(),
        command: format!("built-in {CHANGED}"),
        exit_code: Some(i32::from(!passed)),
        passed,
        fails_without_change: false,
        timed_out_to_ci: false,
        toolchain: None,
        millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        output: crate::evidence::tail(&crate::redact::redact(&output).0, OUTPUT_KEPT),
        cost: None,
    };
    let Some(start) = start else {
        let output = "check changed needs the Git commit the step started from, to tell which \
                      tests its change adds or edits; this folder has none";
        return (done(false, output.to_owned()), Skipped::default());
    };
    progress(CheckProgress::Starting);
    let changes = match changes(dir, start.commit).await {
        Ok(changes) => changes,
        Err(error) => {
            let output = format!("could not tell what the change changed: {error:#}");
            return (done(false, output), Skipped::default());
        }
    };
    // Without that CI, nothing would run the tests this leaves out.
    let passed = start.passed.filter(|_| ci);
    let merged = match passed {
        Some(passed) => merged_since(dir, passed, start.commit).await,
        None => None,
    };
    let since = passed.filter(|_| merged.is_some()).map(|passed| {
        let short: String = passed.chars().take(12).collect();
        format!(
            "{SELECTED_AFTER_MERGE}`{short}`, where this check passed on the same change; the \
             pull request's CI runs the other tests."
        )
    });
    let recorded = match slots {
        Ok(slots) if ci => Some((slots.home.clone(), times_folder(dir).await)),
        _ => None,
    };
    // It reads this worker's test times, and the folder's Rust files to count its suite.
    let choice = {
        let dir = dir.to_path_buf();
        let threads = test_threads(env);
        tokio::task::spawn_blocking(move || {
            let ci = ci.then(|| PullRequestCi {
                times: recorded
                    .map(|(home, folder)| TestTimes::load(&home, &folder))
                    .unwrap_or_default(),
                threads,
            });
            match &merged {
                Some(merged) => choose_after_merge(&dir, &changes, merged, ci.as_ref()),
                None => choose(&dir, &changes, ci.as_ref()),
            }
        })
        .await
    };
    let Choice {
        selection,
        left_to_ci,
    } = match choice {
        Ok(choice) => choice,
        Err(error) => {
            let output = format!("could not choose the tests to run: {error}");
            return (done(false, output), Skipped::default());
        }
    };
    let after_merge = since.is_some();
    let mut notes: Vec<String> = since.into_iter().collect();
    let unmapped = (!selection.unmapped.is_empty()).then(|| {
        let files = crate::redact::redact(&named(&selection.unmapped)).0;
        format!("{UNMAPPED}{}{NO_TARGET}", crate::team::clip(&files, 2_000))
    });
    let with_warning = |mut result: CheckResult| {
        if let Some(note) = &unmapped {
            result.output.push('\n');
            result.output.push_str(note);
            result.output = crate::evidence::tail(&result.output, OUTPUT_KEPT);
        }
        result
    };
    let done = |passed, output| with_warning(done(passed, output));
    if let Some(left) = left_to_ci {
        notes.insert(0, left);
        return (done(true, notes.join("\n")), Skipped::default());
    }
    let tests = selection.tests.clone();
    let mut skipped = Skipped {
        selected: tests.len(),
        files: selection.unmapped.clone(),
        ..Skipped::default()
    };
    if tests.is_empty() {
        let why = if !selection.unmapped.is_empty() {
            format!("{NOTHING_TO_RUN}no selected test has a known Cargo target.")
        } else if after_merge {
            format!("{RAN_NO_TEST}the merge of the base changed no file with the change's tests.")
        } else {
            format!(
                "{NOTHING_TO_RUN}the change adds or edits no Rust test, and changes no source \
                 file with unit tests."
            )
        };
        notes.insert(0, why);
        return (done(true, notes.join("\n")), skipped);
    }
    let (mut ran, tests) = on_heap(|| {
        run_where_found(
            slots,
            dir,
            tests,
            env,
            limits.build,
            &mut until,
            builds,
            &mut progress,
        )
    })
    .await;
    let tests: Vec<&Selected> = tests.iter().collect();
    if let Ok(slots) = slots {
        let mut times = std::mem::take(&mut ran.times);
        times.selection = Some(selection_id(&selection.tests));
        record_times(&slots.home, CHANGED, dir, times).await;
    }
    if let Some(stopped) = ran.stopped.take() {
        let result = stopped_after(stopped, &ran, &tests, notes);
        return (with_warning(result), skipped);
    }
    let names: Vec<String> = tests.iter().map(|t| t.name.clone()).collect();
    let which = if after_merge {
        "of the files that both the change and the merge of the base changed"
    } else {
        "the change adds or edits, or of the source files it changes"
    };
    let mut summary = vec![format!(
        "Ran the {} test{} {which}: {}.",
        names.len(),
        if names.len() == 1 { "" } else { "s" },
        named(&names)
    )];
    if ran.unexplained {
        summary.push("A run failed before it said which tests failed (see above).".to_owned());
        summary.extend(notes);
        let output = [ran.failed_runs.join("\n\n"), summary.join("\n")].join("\n\n");
        return (done(false, output), skipped);
    }
    let failed: Vec<&Selected> = tests
        .iter()
        .copied()
        .filter(|t| outcome(&ran.outcomes, t) == Some(Outcome::Failed))
        .collect();
    let missing: Vec<String> = tests
        .iter()
        .filter(|t| outcome(&ran.outcomes, t).is_none())
        .map(|t| t.name.clone())
        .collect();
    if !missing.is_empty() {
        notes.push(format!(
            "Not found by name in their targets, so not run: {}.",
            named(&missing)
        ));
    }
    skipped.tests = missing;
    skipped.all_passed = skipped.is_empty()
        && tests
            .iter()
            .all(|t| outcome(&ran.outcomes, t) == Some(Outcome::Passed));
    // A failed test the commit the step started from has may fail there too.
    let (added, existing): (Vec<&Selected>, Vec<&Selected>) =
        failed.iter().copied().partition(|t| t.added);
    let mut anyway: Vec<String> = Vec::new();
    let mut counted: Vec<String> = added.iter().map(|t| t.name.clone()).collect();
    if !existing.is_empty() {
        match on_heap(|| {
            on_start(
                slots,
                dir,
                &start,
                &existing,
                env,
                limits.build,
                &mut until,
                builds,
                &mut progress,
            )
        })
        .await
        {
            Ok(before) => {
                for test in &existing {
                    if outcome(&before, test) == Some(Outcome::Failed) {
                        anyway.push(test.name.clone());
                    } else {
                        counted.push(test.name.clone());
                    }
                }
            }
            Err(why) => {
                notes.push(format!(
                    "Could not run the failed tests on the commit the step started from: {why}"
                ));
                counted.extend(existing.iter().map(|t| t.name.clone()));
            }
        }
    }
    if !anyway.is_empty() {
        let short: String = start.commit.chars().take(12).collect();
        summary.push(format!(
            "Failed on the commit the step started from (`{short}`) too, so not counted: {}.",
            named(&anyway)
        ));
    }
    if !counted.is_empty() {
        summary.push(format!("Failed: {}.", named(&counted)));
    }
    summary.extend(notes);
    let passed = counted.is_empty();
    let output = if ran.failed_runs.is_empty() {
        summary.join("\n")
    } else {
        [ran.failed_runs.join("\n\n"), summary.join("\n")].join("\n\n")
    };
    (done(passed, output), skipped)
}

/// The result of check changed whose runs of `tests` stopped (`stopped`) before they all ran
/// (`ran`), with the check's `notes`. A run that timed out after earlier runs found failures
/// (a failed test, or a failure that named none, such as a build error) fails the check on
/// those failures, so it is no timeout that can be left to the pull request's CI (#2790):
/// with no time left, a failed test the commit the step started from has isn't run there,
/// and counts. Any other stop is the check's result as it was.
fn stopped_after(
    mut stopped: CheckResult,
    ran: &Ran,
    tests: &[&Selected],
    notes: Vec<String>,
) -> CheckResult {
    stopped.name = CHANGED.to_owned();
    let failed: Vec<String> = tests
        .iter()
        .filter(|t| outcome(&ran.outcomes, t) == Some(Outcome::Failed))
        .map(|t| t.name.clone())
        .collect();
    let timed_out = format!("check {CHANGED} timed out after ");
    let Some(why) = stopped
        .stop_reason()
        .filter(|why| why.starts_with(&timed_out))
    else {
        return stopped;
    };
    if failed.is_empty() && !ran.unexplained {
        return stopped;
    }
    let mut summary = vec![format!("Stopped before it ran every test: {why}.")];
    if ran.unexplained {
        summary.push("A run failed before it said which tests failed (see above).".to_owned());
    }
    if !failed.is_empty() {
        summary.push(format!("Failed: {}.", named(&failed)));
    }
    summary.extend(notes);
    stopped.passed = false;
    stopped.exit_code = Some(1);
    stopped.output = crate::evidence::tail(
        &crate::redact::redact(&[ran.failed_runs.join("\n\n"), summary.join("\n")].join("\n\n")).0,
        OUTPUT_KEPT,
    );
    stopped
}

/// The outcomes of `tests` on the commit the step started from, in a clean checkout of it,
/// built for at most `build` and run until the tests' deadline `until`, which its build moves
/// on as [`run_tests`] does. It builds into the step's folder's `target` unless
/// `CARGO_TARGET_DIR` says where, so what both share is built once.
#[allow(clippy::too_many_arguments)]
async fn on_start(
    slots: Result<&CheckSlots, &anyhow::Error>,
    dir: &Path,
    start: &Start<'_>,
    tests: &[&Selected],
    env: &[(String, String)],
    build: Duration,
    until: &mut Instant,
    builds: &mut Builds,
    progress: &mut impl FnMut(CheckProgress),
) -> Result<Outcomes, String> {
    let wt = crate::worktree::Worktree::for_check(start.repo, start.root, start.commit)
        .await
        .map_err(|e| crate::runs::one_line(&format!("{e:#}")))?;
    let base_dir = wt.path.join(start.prefix);
    let mut env = env.to_vec();
    let target_set = env.iter().any(|(k, _)| k == "CARGO_TARGET_DIR")
        || std::env::var_os("CARGO_TARGET_DIR").is_some();
    let target = dir.join("target");
    if !target_set && let Some(target) = target.to_str() {
        env.push(("CARGO_TARGET_DIR".to_owned(), target.to_owned()));
    }
    let ran = run_tests(
        slots, &base_dir, tests, &env, build, until, builds, progress,
    )
    .await;
    if let Some(stopped) = ran.stopped {
        return Err(crate::runs::one_line(&stopped.output));
    }
    if ran.unexplained {
        return Err("a run there failed before it said which tests failed".to_owned());
    }
    Ok(ran.outcomes)
}

/// Names as Markdown code, the first 20 of them, then how many more.
fn named(names: &[String]) -> String {
    const LISTED: usize = 20;
    let listed = names.len().min(LISTED);
    let mut text = crate::worktree::conflicts_named(&names[..listed]);
    if names.len() > listed {
        text += &format!(", and {} more", names.len() - listed);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check_history::testing::test_times;

    /// Issue #2790: when a later target's run of check changed times out after an earlier
    /// one found a failed test or a build error, the check fails on that failure, and isn't
    /// left to the pull request's CI as a timeout. A timeout with no failure before it is.
    #[test]
    fn a_timeout_after_a_known_failure_fails_check_changed_rather_than_go_to_ci() {
        let test = |name: &str| Selected {
            unit: Unit {
                package: String::new(),
                target: Target::Lib,
            },
            name: name.to_owned(),
            added: true,
            shared: false,
            others: Vec::new(),
        };
        let (added, slow) = (test("tests::added"), test("tests::slow"));
        let tests = [&added, &slow];
        let timed_out = CheckResult {
            name: CHANGED.to_owned(),
            command: "cargo test --lib".into(),
            exit_code: None,
            passed: false,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1_800_000,
            output: "timed out after 1800s".into(),
            cost: None,
        };
        let ran = |outcomes: &[(&str, Outcome)], unexplained: bool| Ran {
            outcomes: BTreeMap::from([(
                added.unit.clone(),
                outcomes
                    .iter()
                    .map(|(n, o)| ((*n).to_owned(), *o))
                    .collect(),
            )]),
            failed_runs: vec!["$ cargo test --lib\nerror".into()],
            unexplained,
            stopped: None,
            times: Times::default(),
        };
        let notes = || vec!["a note".to_owned()];

        for (earlier, says) in [
            (
                ran(&[("tests::added", Outcome::Failed)], false),
                "Failed: `tests::added`.",
            ),
            (ran(&[], true), "A run failed before it said"),
        ] {
            let mut result = stopped_after(timed_out.clone(), &earlier, &tests, notes());
            result.leave_timeout_to_ci();
            assert_eq!(result.stop_reason(), None, "{}", result.output);
            assert!(result.blocks(true), "{}", result.output);
            for part in [says, "timed out after 1800s", "a note"] {
                assert!(result.output.contains(part), "{}", result.output);
            }
        }

        let passed = ran(&[("tests::added", Outcome::Passed)], false);
        let mut result = stopped_after(timed_out.clone(), &passed, &tests, notes());
        assert_eq!(result, timed_out);
        result.leave_timeout_to_ci();
        assert!(!result.blocks(true));
    }

    #[test]
    fn test_functions_are_found_by_their_attribute_with_their_module_path_and_text() {
        let source = r##"
//! A file with tests.
pub fn add(a: u32, b: u32) -> u32 { a + b }

#[test]
fn top() { assert_eq!(add(1, 1), 2); }

#[cfg(test)]
mod tests {
    use super::*;

    /// Doc comments aren't part of the text.
    #[test]
    #[should_panic]
    fn panics() {
        let brace = "}"; let open = '{'; let raw = r#"}}"#; // a } in a comment
        /* and { in /* a nested */ one */
        panic!("{brace}{open}{raw}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn waits() -> Result<(), String> { Ok(()) }

    fn helper<'a>(x: &'a str) -> &'a str { x }

    mod inner {
        #[test]
        fn deep() { let b = b'}'; let _ = b; }
    }
}

#[cfg(test)]
mod more;
"##;
        let found = test_functions(source);
        let names: Vec<&str> = found.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            ["top", "tests::panics", "tests::waits", "tests::inner::deep"]
        );
        assert_eq!(
            found[0].1,
            "#[test]\nfn top() { assert_eq!(add(1, 1), 2); }"
        );
        assert!(
            found[1]
                .1
                .starts_with("#[test]\n    #[should_panic]\n    fn panics()")
        );
        assert!(
            found[1]
                .1
                .ends_with("panic!(\"{brace}{open}{raw}\");\n    }")
        );
        assert!(
            found[2]
                .1
                .starts_with("#[tokio::test(flavor = \"multi_thread\")]")
        );
    }

    /// Issue #1319: of an integration test file only the tests the change adds or edits run;
    /// of a source file every unit test; nothing of files without tests or of no target.
    #[test]
    fn the_changed_check_picks_the_tests_a_change_adds_or_edits_and_a_source_files_units() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["src/shares", "tests/cli", "tests/common"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        for (file, text) in [
            ("Cargo.toml", ""),
            ("src/lib.rs", ""),
            ("tests/cli/main.rs", "mod args;"),
        ] {
            std::fs::write(dir.path().join(file), text).unwrap();
        }
        let ui_before = "#[test]\nfn kept() {}\n#[test]\nfn edited() { one(); }\n";
        let ui_after = "#[test]\r\nfn kept() {}\r\n#[test]\r\nfn edited() { two(); }\r\n\
                        #[test]\r\nfn added() {}\r\n";
        let units = "pub fn x() {}\n#[cfg(test)]\nmod tests {\n#[test]\nfn old() {}\n}\n";
        let change = |path: &str, before: Option<&str>, after: Option<&str>| FileChange {
            path: path.to_owned(),
            before: before.map(str::to_owned),
            after: after.map(str::to_owned),
        };
        let changes = [
            change("tests/ui.rs", Some(ui_before), Some(ui_after)),
            change(
                "src/shares/mod.rs",
                Some(units),
                Some(&units.replace("{}\n}", "{ }\n}")),
            ),
            change(
                "src/plan.rs",
                Some(units),
                Some(&format!("{units}// more\n")),
            ),
            change("tests/cli/args.rs", None, Some("#[test]\nfn parses() {}\n")),
            // Beside a `main.rs` that doesn't declare it.
            change("tests/cli/orphan.rs", None, Some("#[test]\nfn lost() {}\n")),
            change(
                "tests/common/mod.rs",
                None,
                Some("#[test]\nfn helper() {}\n"),
            ),
            change("src/gone.rs", Some(units), None),
            change("src/no_tests.rs", None, Some("pub fn y() {}\n")),
            change("build.rs", None, Some("#[test]\nfn odd() {}\n")),
        ];
        let selection = select(dir.path(), &changes);
        let unit = |target: Target| Unit {
            package: String::new(),
            target,
        };
        let test = |target: Target, name: &str, added: bool| Selected {
            unit: unit(target),
            name: name.to_owned(),
            added,
            shared: false,
            others: Vec::new(),
        };
        let ui = Target::Test("ui".into());
        assert_eq!(
            selection.tests,
            [
                test(ui.clone(), "edited", false),
                test(ui, "added", true),
                test(Target::Lib, "shares::tests::old", false),
                test(Target::Lib, "plan::tests::old", false),
                test(Target::Test("cli".into()), "args::parses", true),
            ]
        );
        assert_eq!(
            selection.unmapped,
            ["tests/cli/orphan.rs", "tests/common/mod.rs", "build.rs"]
        );
        assert_eq!(
            commands(&unit(Target::Test("ui".into())), &["a", "b::c"], true),
            ["cargo test --locked --test ui -- --exact a b::c"]
        );
        let many: Vec<String> = (0..400)
            .map(|n| format!("module::tests::case_{n}"))
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let split = commands(&unit(Target::Lib), &many, false);
        assert!(split.len() > 1, "{}", split.len());
        assert!(split.iter().all(|c| c.len() <= MAX_COMMAND));
        assert!(
            split
                .iter()
                .all(|c| c.starts_with("cargo test --lib -- --exact "))
        );
    }

    /// The tests of a file that an integration test's root includes are that target's, by the
    /// names they have where it is included; those of a file beside it that it doesn't aren't.
    #[test]
    fn the_changed_check_picks_the_tests_of_a_file_its_target_includes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("tests/cli")).unwrap();
        let ui = "#[cfg(false)]\n#[path = \"ui/pages.rs\"]\nmod pages;\n\
                  include!(\"ui/pages.rs\");\nmod web { include!(\"ui/web.rs\"); }\n\
                  // include!(\"ui/other.rs\");\n";
        for (file, text) in [
            ("Cargo.toml", ""),
            ("tests/ui.rs", ui),
            ("tests/cli/main.rs", "mod args;\ninclude!(\"runs.rs\");\n"),
            ("tests/web.rs", "include!(\"parts/forms.rs\");\n"),
            ("tests/spaced.rs", "include !(\"spaced/a.rs\");\n"),
            (
                "tests/joined.rs",
                "include!(concat!(\"joined/pa\", \"ges.rs\"));\n",
            ),
        ] {
            std::fs::write(dir.path().join(file), text).unwrap();
        }
        let before = "#[test]\nfn kept() {}\n#[test]\nfn edited() { one(); }\n";
        let changes = [
            "tests/ui/pages.rs",
            "tests/ui/web.rs",
            "tests/ui/other.rs",
            "tests/cli/runs.rs",
            "tests/cli/args.rs",
            "tests/parts/forms.rs",
            "tests/spaced/a.rs",
            "tests/joined/pages.rs",
        ]
        .map(|path| FileChange {
            path: path.to_owned(),
            before: Some(before.to_owned()),
            after: Some(before.replace("one", "two")),
        });
        let selection = select(dir.path(), &changes);
        let selected: Vec<(&Target, &str)> = (selection.tests.iter())
            .map(|test| (&test.unit.target, test.name.as_str()))
            .collect();
        let [ui, cli, web, spaced, joined] =
            ["ui", "cli", "web", "spaced", "joined"].map(|name| Target::Test(name.into()));
        assert_eq!(
            selected,
            [
                (&ui, "edited"),
                (&ui, "web::edited"),
                (&cli, "edited"),
                (&cli, "args::edited"),
                (&web, "edited"),
                (&spaced, "edited"),
                (&joined, "edited"),
            ]
        );
        assert_eq!(selection.unmapped, ["tests/ui/other.rs"]);
    }

    #[test]
    fn shared_modules_run_once_in_the_first_target_by_its_declared_names() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        std::fs::create_dir_all(dir.join("tests/common/forms")).unwrap();
        std::fs::create_dir(dir.join("tests/b")).unwrap();
        let path = "tests/common/forms/login.rs";
        let test = "#[test]\nfn opens() {}\n";
        for (file, text) in [
            ("Cargo.toml", ""),
            ("tests/.hidden.rs", "mod common;"),
            ("tests/z.rs", "mod common;"),
            ("tests/a.rs", "#[path = \"common/mod.rs\"] pub mod shared;"),
            (
                "tests/b/main.rs",
                "#[cfg_attr(test, path = \"../common/mod.rs\")] mod alternate;",
            ),
            ("tests/common/mod.rs", "mod forms;"),
            ("tests/common/forms.rs", "mod login;"),
            (path, test),
        ] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        let change = FileChange {
            path: path.into(),
            before: None,
            after: Some(test.into()),
        };
        let all = owners(dir);
        assert_eq!(all[path].len(), 3);
        for (target, prefix, root) in [
            ("a", "shared", "a.rs"),
            ("b", "alternate", "b/main.rs"),
            ("z", "common", "z.rs"),
        ] {
            let selected = select(dir, std::slice::from_ref(&change));
            assert_eq!(selected.tests.len(), 1, "{selected:?}");
            assert_eq!(selected.tests[0].unit.target, Target::Test(target.into()));
            assert_eq!(
                selected.tests[0].name,
                format!("{prefix}::forms::login::opens")
            );
            std::fs::remove_file(dir.join("tests").join(root)).unwrap();
        }
    }

    #[test]
    fn disabled_modules_do_not_own_an_include_with_a_comment_before_the_bang() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        std::fs::create_dir_all(dir.join("tests/ui")).unwrap();
        let file = "tests/ui/pages.rs";
        let disabled = "#[cfg(false)] #[path = \"ui/pages.rs\"] mod pages;\n";
        std::fs::write(dir.join(file), "#[test]\nfn opens() {}").unwrap();
        std::fs::write(dir.join("tests/a.rs"), disabled).unwrap();
        let other = "#[cfg_attr(false, path = \"ui/pages.rs\")] mod other;";
        std::fs::write(dir.join("tests/b.rs"), other).unwrap();
        let off = "#![cfg(false)]\nuse std::env;\ninclude!(\"ui/pages.rs\");";
        std::fs::write(dir.join("tests/c.rs"), off).unwrap();
        assert_eq!(target_of(dir, file, &mut TestTargets::default()), None);
        let ui = format!("{disabled}include /* a comment */ !(\"ui/pages.rs\");");
        std::fs::write(dir.join("tests/ui.rs"), ui).unwrap();
        assert_eq!(
            target_of(dir, file, &mut TestTargets::default()),
            Some((Target::Test("ui".into()), String::new(), true))
        );
    }

    #[test]
    fn a_cfg_that_cfg_attr_adds_disables_an_owner() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        std::fs::create_dir_all(dir.join("tests/common")).unwrap();
        let file = "tests/common/pages.rs";
        std::fs::write(dir.join(file), "#[test]\nfn opens() {}").unwrap();
        let load = "#[path = \"common/pages.rs\"] mod pages;";
        std::fs::write(dir.join("tests/z.rs"), load).unwrap();
        for disabled in [
            "#[cfg_attr(test, cfg(any()))]",
            "#[cfg_attr(test, allow(dead_code), cfg_attr(not(false), cfg(false)))]",
            "#![cfg_attr(test, cfg(any()))]",
        ] {
            std::fs::write(dir.join("tests/a.rs"), format!("{disabled} {load}")).unwrap();
            assert_eq!(
                targets_of(dir, file, &mut TestTargets::default()),
                [(Target::Test("z".into()), "pages".into(), true)],
                "{disabled}"
            );
        }
    }

    #[test]
    fn an_inner_cfg_disables_its_whole_inline_module_and_not_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        std::fs::create_dir_all(dir.join("tests/common")).unwrap();
        let file = "tests/common/pages.rs";
        std::fs::write(dir.join(file), "#[test]\nfn opens() {}").unwrap();
        let load = "#[path = \"../common/pages.rs\"] mod pages;";
        for disabled in ["#![cfg(any())]", "#![cfg_attr(test, cfg(any()))]"] {
            let root = format!(
                "mod off {{ {disabled} use std::fs; mod inner {{ fn f() {{}} }} {load} }}\n\
                 mod on {{ {load} }}"
            );
            std::fs::write(dir.join("tests/a.rs"), root).unwrap();
            assert_eq!(
                targets_of(dir, file, &mut TestTargets::default()),
                [(Target::Test("a".into()), "on::pages".into(), true)],
                "{disabled}"
            );
        }
    }

    /// The program of a root file holds the tests of the files that one includes, by the names
    /// they have there, and not by those of a `mod` that is never built.
    #[test]
    fn a_program_holds_the_tests_of_the_files_its_root_includes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("core/tests/ui")).unwrap();
        let ui = "#[cfg(false)]\n#[path = \"ui/pages.rs\"]\nmod pages;\n\
                  include!(\"ui/pages.rs\");\nmod web { include!(\"ui/web.rs\"); }\n";
        for (file, text) in [
            ("ui.rs", ui),
            ("ui/pages.rs", "#[test]\nfn loads() {}\n"),
            ("ui/web.rs", "#[test]\nfn saves() {}\n"),
        ] {
            std::fs::write(dir.path().join("core/tests").join(file), text).unwrap();
        }
        let mut read = BTreeMap::new();
        let mut held = |name| holds(dir.path(), "core", "core/tests/ui.rs", name, &mut read);
        assert!(held("loads") && held("web::saves"));
        assert!(!held("pages::loads") && !held("saves"));
    }

    #[test]
    fn the_changed_check_reads_each_tests_outcome_even_from_output_cut_before_its_line() {
        let output = concat!(
            "[... 900 characters cut]\n",
            "test tests::fine ... ok\n",
            "test tests::skipped ... ignored, slow\n\n",
            "failures:\n\n---- tests::broken stdout ----\nassertion failed\n\n",
            "failures:\n    tests::broken\n    tests::cut\n\n",
            "test result: FAILED. 1 passed; 2 failed; 1 ignored; 0 measured\n",
        );
        let found = outcomes(output);
        assert_eq!(found["tests::fine"], Outcome::Passed);
        assert_eq!(found["tests::skipped"], Outcome::Ignored);
        assert_eq!(found["tests::broken"], Outcome::Failed);
        assert_eq!(found["tests::cut"], Outcome::Failed);
        assert_eq!(found.len(), 4);
    }

    /// A package at `dir` whose library's suite is the unit tests of `files`, as (module, how
    /// many): `a::tests::t0`, `a::tests::t1` and so on. Returns the change that edits the files
    /// `edited` of them, each without changing its tests.
    fn suite(dir: &Path, files: &[(&str, usize)], edited: &[&str]) -> Vec<FileChange> {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "").unwrap();
        let mods: String = files.iter().map(|(f, _)| format!("mod {f};\n")).collect();
        std::fs::write(dir.join("src/lib.rs"), mods).unwrap();
        // Not the suite's: a file in the build folder.
        std::fs::write(dir.join("target/debug/x.rs"), "#[test]\nfn built() {}\n").unwrap();
        let units = |n: usize| {
            let tests: String = (0..n)
                .map(|i| format!("#[test]\nfn t{i}() {{}}\n"))
                .collect();
            format!("pub fn x() {{}}\n#[cfg(test)]\nmod tests {{\n{tests}}}\n")
        };
        for (file, n) in files {
            std::fs::write(dir.join(format!("src/{file}.rs")), units(*n)).unwrap();
        }
        edited
            .iter()
            .map(|file| {
                let path = format!("src/{file}.rs");
                let text = std::fs::read_to_string(dir.join(&path)).unwrap();
                FileChange {
                    path,
                    before: Some(text.replace("pub fn x() {}", "pub fn x() { }")),
                    after: Some(text),
                }
            })
            .collect()
    }

    const MINUTE: u64 = 60_000;

    /// What check changed estimates from, on a worker that recorded `times` and runs `threads`
    /// tests at the same time.
    fn ci(times: TestTimes, threads: usize) -> PullRequestCi {
        PullRequestCi { times, threads }
    }

    /// The times of the library's first tests of `src/a.rs`, in milliseconds.
    fn times_of_a(millis: &[u64]) -> TestTimes {
        let names: Vec<String> = (0..millis.len())
            .map(|i| format!("a::tests::t{i}"))
            .collect();
        let tests: Vec<(&str, &str, u64)> = names
            .iter()
            .zip(millis)
            .map(|(name, millis)| ("src/lib.rs", name.as_str(), *millis))
            .collect();
        test_times(&tests)
    }

    /// A run of `check` of `binaries` that took `minutes`.
    fn run_of(check: &str, binaries: &[&str], minutes: u64) -> CheckTime {
        CheckTime {
            check: check.to_owned(),
            millis: minutes * MINUTE,
            binaries: binaries.iter().map(|b| (*b).to_owned()).collect(),
            ..CheckTime::default()
        }
    }

    /// Issues #2790 and #4668: a small share of the suite's tests that took this worker 40
    /// minutes is left to the pull request's CI, saying how long and in which binary.
    #[test]
    fn six_percent_of_the_suite_that_took_forty_minutes_is_left_to_ci_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let change = suite(dir.path(), &[("a", 3), ("b", 47)], &["a"]);
        let ci = ci(times_of_a(&[20 * MINUTE; 3]), 2);
        let left = choose(dir.path(), &change, Some(&ci));
        assert_eq!(left.selection.tests.len(), 3);
        assert_eq!(
            left.left_to_ci.as_deref(),
            Some(
                "left to CI: changed selects 3 of 50 tests (an estimated 40 min on this worker \
                 from its recorded times for the tests, 40 min of it in `src/lib.rs`, over 10 \
                 min); the pull request's CI runs the tests, so none ran on this worker."
            )
        );
    }

    /// Issue #4668: a large share of the suite's tests that took 3 minutes on the clock runs,
    /// though the tests' own times add up to over 10 minutes: they run at the same time.
    #[test]
    fn forty_percent_of_the_suite_that_took_three_minutes_runs() {
        let dir = tempfile::tempdir().unwrap();
        let change = suite(dir.path(), &[("a", 20), ("b", 30)], &["a"]);
        let times = times_of_a(&[36_000; 20]);
        let runs = choose(dir.path(), &change, Some(&ci(times.clone(), 4)));
        assert_eq!((runs.selection.tests.len(), runs.left_to_ci), (20, None));
        // One at a time they take 12 minutes.
        let left = choose(dir.path(), &change, Some(&ci(times, 1))).left_to_ci;
        assert!(left.unwrap().contains("an estimated 12 min on this worker"));
    }

    /// Issue #4668: an estimate of 10 minutes runs, and one just over it doesn't.
    #[test]
    fn a_selection_estimated_at_ten_minutes_runs_and_one_just_over_is_left_to_ci() {
        let dir = tempfile::tempdir().unwrap();
        let change = suite(dir.path(), &[("a", 2), ("b", 1)], &["a"]);
        for (last, left) in [(6 * MINUTE, false), (6 * MINUTE + 1, true)] {
            let ci = ci(times_of_a(&[4 * MINUTE, last]), 1);
            let choice = choose(dir.path(), &change, Some(&ci));
            assert_eq!(choice.left_to_ci.is_some(), left, "{choice:?}");
        }
    }

    /// Issue #4668: a test with no recorded time counts as the median of its binary's tests,
    /// not as nothing and not as the longest.
    #[test]
    fn a_test_with_no_recorded_time_counts_as_its_binarys_median() {
        let dir = tempfile::tempdir().unwrap();
        let change = suite(dir.path(), &[("a", 5)], &["a"]);
        // 1 + 2 + 6 minutes, and 2 for each of the other two.
        let ci = ci(times_of_a(&[MINUTE, 2 * MINUTE, 6 * MINUTE]), 1);
        let left = choose(dir.path(), &change, Some(&ci)).left_to_ci.unwrap();
        assert!(
            left.contains("(an estimated 13 min on this worker"),
            "{left}"
        );
    }

    /// Issue #4668: `cargo test` runs the binaries one after another, so their times add up,
    /// and the reason names the one that takes the most.
    #[test]
    fn the_times_of_several_binaries_add_up_and_the_longest_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let mut change = suite(dir.path(), &[("a", 1)], &["a"]);
        let api = "#[test]\nfn slow() {}\n";
        std::fs::create_dir_all(dir.path().join("tests")).unwrap();
        std::fs::write(dir.path().join("tests/api.rs"), api).unwrap();
        change.push(FileChange {
            path: "tests/api.rs".into(),
            before: None,
            after: Some(api.into()),
        });
        let mut times = test_times(&[
            ("src/lib.rs", "a::tests::t0", 4 * MINUTE),
            ("tests/api.rs", "slow", 7 * MINUTE),
        ]);
        let left = choose(dir.path(), &change, Some(&ci(times.clone(), 8)));
        let why = left.left_to_ci.unwrap();
        assert!(
            why.contains("an estimated 11 min on this worker")
                && why.contains("7 min of it in `tests/api.rs`, over 10 min"),
            "{why}"
        );

        // One of them has no times: the last run of both says how long they take together.
        times.binaries.remove("src/lib.rs");
        let both = ["src/lib.rs", "tests/api.rs"];
        times.runs = vec![run_of(CHANGED, &both, 12)];
        times.runs[0].longest = Some("src/lib.rs".into());
        let left = choose(dir.path(), &change, Some(&ci(times.clone(), 8)));
        let why = left.left_to_ci.unwrap();
        assert!(
            why.contains(
                "an estimated 12 min on this worker from its recorded time for the last changed \
                 run of the same binaries, most of it in `src/lib.rs`, over 10 min"
            ),
            "{why}"
        );
        // A shorter run than the known tests take can't be the time of both.
        times.runs[0].millis = MINUTE;
        times
            .binaries
            .get_mut("tests/api.rs")
            .unwrap()
            .tests
            .get_mut("slow")
            .unwrap()
            .millis = vec![11 * MINUTE];
        let left = choose(dir.path(), &change, Some(&ci(times, 8)));
        assert!(left.left_to_ci.unwrap().contains("an estimated 11 min"));
    }

    /// Issue #4668: cargo runs a package's programs one after another, each with the names of
    /// all the tests, so each counts by its own tests' times, also for tests of the same name.
    #[test]
    fn the_times_of_a_packages_programs_add_up_also_for_tests_of_the_same_name() {
        let dir = tempfile::tempdir().unwrap();
        let slow = "fn main() {}\n#[cfg(test)]\nmod tests {\n#[test]\nfn slow() {}\n}\n";
        let part = "#[cfg(test)]\nmod tests {\n#[test]\nfn part() {}\n}\n";
        std::fs::create_dir_all(dir.path().join("src/bin/two")).unwrap();
        for (file, text) in [
            ("Cargo.toml", ""),
            ("src/bin/one.rs", slow),
            ("src/bin/two/main.rs", slow),
            ("src/bin/two/part.rs", part),
            ("src/bin/three.rs", "fn main() {}\n"),
        ] {
            std::fs::write(dir.path().join(file), text).unwrap();
        }
        let added = |file: &str, text: &str| FileChange {
            path: file.into(),
            before: None,
            after: Some(text.into()),
        };
        let times = |two: u64| {
            test_times(&[
                ("src/bin/one.rs", "tests::slow", 6 * MINUTE),
                ("src/bin/two/main.rs", "tests::slow", two * MINUTE),
            ])
        };
        // Only one of the programs changed, but the other's test of that name runs too.
        let one = [added("src/bin/one.rs", slow)];
        let left = choose(dir.path(), &one, Some(&ci(times(7), 8)));
        let why = left.left_to_ci.unwrap();
        assert!(
            why.contains("an estimated 13 min on this worker")
                && why.contains("7 min of it in `src/bin/two/main.rs`"),
            "{why}"
        );
        let runs = choose(dir.path(), &one, Some(&ci(times(4), 8)));
        assert_eq!(runs.left_to_ci, None);

        // A test with no time counts as its own program's median, after that program's others.
        let both = [
            added("src/bin/one.rs", slow),
            added("src/bin/two/part.rs", part),
        ];
        let left = choose(dir.path(), &both, Some(&ci(times(7), 1)));
        let why = left.left_to_ci.unwrap();
        assert!(why.contains("an estimated 20 min"), "{why}");

        // Both changed: each program runs its test of that name once, 10 minutes in all.
        let both = [
            added("src/bin/one.rs", slow),
            added("src/bin/two/main.rs", slow),
        ];
        let runs = choose(dir.path(), &both, Some(&ci(times(4), 1)));
        assert_eq!((runs.selection.tests.len(), runs.left_to_ci), (2, None));
    }

    /// Issue #4668: with no test times, the last run of `changed` that ran the same binaries
    /// says how long the selection takes, not an older one, one that ended with a failed test,
    /// another check's, or one of other binaries.
    #[test]
    fn with_no_test_times_the_last_changed_run_of_the_same_binaries_counts() {
        let dir = tempfile::tempdir().unwrap();
        let change = suite(dir.path(), &[("a", 1), ("b", 9)], &["a"]);
        let lib = ["src/lib.rs"];
        for (older, last, left) in [(1, 12, true), (12, 9, false)] {
            let times = TestTimes {
                runs: vec![
                    run_of(CHANGED, &lib, older),
                    run_of(CHANGED, &lib, last),
                    // A failed test ended it at once.
                    CheckTime {
                        failed: true,
                        ..run_of(CHANGED, &lib, older)
                    },
                    run_of(CHANGED, &["src/lib.rs", "tests/api.rs"], 10 + older),
                    run_of("test", &lib, 10 + older),
                ],
                ..TestTimes::default()
            };
            let choice = choose(dir.path(), &change, Some(&ci(times, 8)));
            assert_eq!(choice.left_to_ci.is_some(), left, "{choice:?}");
            if let Some(why) = choice.left_to_ci {
                assert!(
                    why.contains("12 min") && why.contains("in `src/lib.rs`"),
                    "{why}"
                );
            }
        }
    }

    /// Issue #4668: with no test times and no run of the same binaries, the tests run, however
    /// many of the suite's they are, which records their times.
    #[test]
    fn with_no_recorded_time_and_no_such_run_the_tests_run() {
        let dir = tempfile::tempdir().unwrap();
        let change = suite(dir.path(), &[("a", 5), ("b", 1)], &["a", "b"]);
        let mut times = test_times(&[("tests/api.rs", "slow", 60 * MINUTE)]);
        times.runs = vec![run_of(CHANGED, &["tests/api.rs"], 60)];
        for times in [TestTimes::default(), times] {
            let runs = choose(dir.path(), &change, Some(&ci(times, 8)));
            assert_eq!(runs.left_to_ci, None);
            assert_eq!(runs.selection, select(dir.path(), &change));
            assert_eq!(runs.selection.tests.len(), 6);
        }
    }

    /// Issue #4668: when the time limit stopped the last run of a selection, the same tests are
    /// left to CI, though those that finished were quick. Other tests of the same binary still
    /// run, and so do these once each has passed in a later run, or when a limit of at most 10
    /// minutes stopped them.
    #[test]
    fn a_selection_whose_last_run_the_limit_stopped_is_left_to_ci() {
        let dir = tempfile::tempdir().unwrap();
        let change = suite(dir.path(), &[("a", 3), ("b", 3)], &["a"]);
        let selected = select(dir.path(), &change).tests;
        let mut times = times_of_a(&[1_000, 1_000]);
        let recorded = times.binaries["src/lib.rs"].at_ms;
        times.runs = vec![CheckTime {
            at_ms: recorded,
            at_least: true,
            selection: Some(selection_id(selected.iter().rev())),
            longest: Some("src/lib.rs".into()),
            ..run_of(CHANGED, &["src/lib.rs"], 30)
        }];
        let choice = |times: &TestTimes, change: &[FileChange]| {
            choose(dir.path(), change, Some(&ci(times.clone(), 8))).left_to_ci
        };
        assert_eq!(
            choice(&times, &change).as_deref(),
            Some(
                "left to CI: changed selects 3 of 6 tests (the time limit stopped their last run \
                 on this worker after 30 min, most of it in `src/lib.rs`); the pull request's CI \
                 runs the tests, so none ran on this worker."
            )
        );
        // Its output didn't say which binaries ran: it names those of the tests.
        times.runs[0].binaries.clear();
        times.runs[0].longest = None;
        let why = choice(&times, &change).unwrap();
        assert!(why.contains("after 30 min, in `src/lib.rs`);"), "{why}");
        let other = suite(dir.path(), &[("a", 3), ("b", 3)], &["b"]);
        assert_eq!(choice(&times, &other), None);

        let mut later = times_of_a(&[1_000; 3]);
        for test in later
            .binaries
            .get_mut("src/lib.rs")
            .unwrap()
            .tests
            .values_mut()
        {
            test.at_ms = recorded + 1;
        }
        later.runs = times.runs.clone();
        assert_eq!(choice(&later, &change), None);
        // A later run of them that ended counts too, unless a failed test ended it.
        times.runs.push(CheckTime {
            at_least: false,
            failed: true,
            ..times.runs[0].clone()
        });
        assert!(choice(&times, &change).is_some());
        times.runs[1].failed = false;
        assert_eq!(choice(&times, &change), None);
        // A shorter limit's stop doesn't say that they take over 10 minutes.
        times.runs.pop();
        times.runs[0].millis = 10 * MINUTE;
        assert_eq!(choice(&times, &change), None);
        times.runs[0].millis += 1;
        assert!(choice(&times, &change).is_some());
    }

    /// Issue #4668: when the time limit stopped a package's programs, a later pass of a test in
    /// one of them says nothing of another's test of that name. A program that doesn't have the
    /// test isn't waited for.
    #[test]
    fn a_stopped_selection_runs_again_only_once_every_program_passed_its_tests() {
        let dir = tempfile::tempdir().unwrap();
        let slow = "fn main() {}\n#[cfg(test)]\nmod tests {\n#[test]\nfn slow() {}\n}\n";
        std::fs::create_dir_all(dir.path().join("src/bin")).unwrap();
        for (file, text) in [
            ("Cargo.toml", ""),
            ("src/bin/one.rs", slow),
            ("src/bin/two.rs", slow),
            ("src/bin/three.rs", "fn main() {}\n"),
        ] {
            std::fs::write(dir.path().join(file), text).unwrap();
        }
        let change = [FileChange {
            path: "src/bin/one.rs".into(),
            before: None,
            after: Some(slow.into()),
        }];
        let selected = select(dir.path(), &change).tests;
        let (one, two) = ("src/bin/one.rs", "src/bin/two.rs");
        // Both have a short time from before the stop.
        let mut times = test_times(&[(one, "tests::slow", 1_000), (two, "tests::slow", 1_000)]);
        let stopped = times.binaries[one].at_ms;
        times.runs = vec![CheckTime {
            at_ms: stopped,
            at_least: true,
            selection: Some(selection_id(&selected)),
            ..run_of(CHANGED, &[one, two], 30)
        }];
        let left =
            |times: &TestTimes| choose(dir.path(), &change, Some(&ci(times.clone(), 8))).left_to_ci;
        let passed = |times: &mut TestTimes, file: &str| {
            let tests = &mut times.binaries.get_mut(file).unwrap().tests;
            tests.get_mut("tests::slow").unwrap().at_ms = stopped + 1;
        };
        passed(&mut times, one);
        assert!(left(&times).is_some_and(|why| why.contains("the time limit stopped")));
        // Nor when the other has never finished it: its file says that it has it.
        let mut never = times.clone();
        never.binaries.remove(two);
        assert!(left(&never).is_some_and(|why| why.contains("the time limit stopped")));
        passed(&mut times, two);
        assert_eq!(left(&times), None);
    }

    /// Issue #4668: `--bins` runs a name in every program, so changing one or both of the
    /// programs with a test of that name selects the same run, and a stop of one is the other's.
    /// Names that fill several commands run again in each that has them, which is another run.
    #[test]
    fn a_stopped_selection_is_the_same_for_one_or_both_programs_with_its_tests() {
        let dir = tempfile::tempdir().unwrap();
        let hang = "fn main() {}\n#[cfg(test)]\nmod tests {\n#[test]\nfn hang() {}\n}\n";
        let (one, two) = ("src/bin/one.rs", "src/bin/two.rs");
        std::fs::create_dir_all(dir.path().join("src/bin")).unwrap();
        for (file, text) in [("Cargo.toml", ""), (one, hang), (two, hang)] {
            std::fs::write(dir.path().join(file), text).unwrap();
        }
        let changed = |file: &str| FileChange {
            path: file.into(),
            before: None,
            after: Some(hang.into()),
        };
        let (first, both) = ([changed(one)], [changed(one), changed(two)]);
        for (stopped, next) in [(&first[..], &both[..]), (&both[..], &first[..])] {
            let selected = select(dir.path(), stopped).tests;
            assert_eq!(selected.len(), stopped.len());
            let mut times = test_times(&[(one, "tests::hang", 1_000), (two, "tests::hang", 1_000)]);
            times.runs = vec![CheckTime {
                at_ms: times.binaries[one].at_ms,
                at_least: true,
                selection: Some(selection_id(&selected)),
                ..run_of(CHANGED, &[one, two], 30)
            }];
            let why = choose(dir.path(), next, Some(&ci(times, 8))).left_to_ci;
            assert!(
                why.as_ref()
                    .is_some_and(|why| why.contains("the time limit stopped")),
                "{why:?}"
            );
        }

        let many: Vec<Selected> = (0..100)
            .map(|i| Selected {
                unit: Unit {
                    package: String::new(),
                    target: Target::Bins,
                },
                name: format!("tests::{}_{i}", "long".repeat(20)),
                added: true,
                shared: false,
                others: Vec::new(),
            })
            .collect();
        assert_ne!(
            selection_id(&many),
            selection_id(many.iter().chain(many.iter()))
        );
    }

    /// Issue #4668: a change to `src/agent/pull_rounds.rs` runs its own unit tests, which stay
    /// under 10 minutes on the clock by times that add up to more, whatever the rest of the
    /// suite takes.
    #[test]
    fn a_change_to_pull_rounds_with_recorded_times_stays_under_ten_minutes() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = "src/agent/pull_rounds.rs";
        let now = std::fs::read_to_string(dir.join(path)).unwrap();
        let change = [FileChange {
            path: path.into(),
            before: Some(format!("// As it was.\n{now}")),
            after: Some(now),
        }];
        let selected = select(dir, &change).tests;
        assert!(selected.len() > 40, "{}", selected.len());
        // 5 to 34 seconds each.
        let mut tests: Vec<(&str, &str, u64)> = selected
            .iter()
            .enumerate()
            .map(|(i, test)| {
                (
                    "src/lib.rs",
                    test.name.as_str(),
                    5_000 + i as u64 % 30 * 1_000,
                )
            })
            .collect();
        let sum: u64 = tests.iter().map(|(_, _, millis)| millis).sum();
        assert!(sum > 10 * MINUTE, "{sum}");
        tests.push(("src/lib.rs", "ui::tests::slow", 40 * MINUTE));
        tests.push(("tests/agents.rs", "slow", 40 * MINUTE));
        let choice = choose(dir, &change, Some(&ci(test_times(&tests), 4)));
        assert_eq!(choice.left_to_ci, None);
        assert_eq!(choice.selection.tests, selected);
    }

    /// Issue #4668: a test's own time counts from when the harness had a thread free for it,
    /// not from the start of its binary, so tests that waited for others aren't counted long.
    #[test]
    fn a_tests_time_starts_when_a_thread_was_free_for_it() {
        let start = Instant::now();
        let named = |finished: &[(&str, Option<u64>)]| {
            finished
                .iter()
                .map(|(name, s)| {
                    (
                        (*name).to_owned(),
                        s.map(|s| start + Duration::from_secs(s)),
                    )
                })
                .collect::<BTreeMap<_, _>>()
        };
        let seconds = |tests, threads| -> Vec<Option<u64>> {
            own_times(tests, start, threads, u64::MAX)
                .into_values()
                .map(|took| {
                    took.map(|took| match took {
                        Took::Within(millis) | Took::Itself(millis) => millis / 1_000,
                    })
                })
                .collect()
        };
        let one = named(&[("a", Some(5)), ("b", Some(6)), ("c", None), ("d", Some(20))]);
        assert_eq!(seconds(one, 1), [Some(5), Some(1), None, Some(14)]);
        // `a` and `b` start together, `c` once `b` is done and `d` once `c` is.
        let two = [("a", 10), ("b", 3), ("c", 5), ("d", 30)].map(|(name, s)| (name, Some(s)));
        assert_eq!(seconds(named(&two), 2), [10, 3, 2, 25].map(Some));
    }

    /// Issue #4668: a selection the time limit stopped is recorded as such even when its output
    /// didn't say which binaries ran, and a run that ended with such output isn't.
    #[test]
    fn a_stopped_selection_is_recorded_even_when_its_output_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let unread = |at_least| Times {
            millis: 30 * MINUTE,
            at_least,
            unread: true,
            selection: Some("id".into()),
            ..Times::default()
        };
        let check = unread(true).run(CHANGED, dir.path()).check.unwrap();
        assert!(check.at_least && check.binaries.is_empty() && check.longest.is_none());
        assert_eq!(check.selection.as_deref(), Some("id"));
        assert_eq!(check.millis, 30 * MINUTE);
        assert_eq!(unread(false).run(CHANGED, dir.path()).check, None);
    }

    /// Issue #2790: where the step's pull request CI doesn't run the folder's tests (or its
    /// work goes to none), check changed runs its selection however large or slow it is.
    #[test]
    fn a_folder_without_ci_tests_still_runs_its_whole_changed_selection() {
        let dir = tempfile::tempdir().unwrap();
        let everything = suite(dir.path(), &[("a", 6), ("b", 3)], &["a", "b"]);
        let runs = choose(dir.path(), &everything, None);
        assert_eq!(runs.left_to_ci, None);
        assert_eq!(runs.selection.tests.len(), 9);
        assert_eq!(runs.selection, select(dir.path(), &everything));
    }

    /// What Git prints for `args` in the repository at `dir`, trimmed.
    fn git_in(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// A Git repository at `dir` whose package has a library with unit tests and an
    /// integration test file whose test always fails; its first commit.
    fn package_at(dir: &Path) -> String {
        let git = |args: &[&str]| git_in(dir, args);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        let files = [
            (
                "Cargo.toml",
                "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            (".gitignore", "/target\n"),
            ("src/lib.rs", LIB),
            ("src/other.rs", OTHER),
            ("tests/api.rs", API),
        ];
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        git(&["init", "-q"]);
        git(&["config", "core.autocrlf", "false"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "start"]);
        git(&["rev-parse", "HEAD"])
    }

    const LIB: &str = "pub mod other;\n\npub fn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n\n\
                       #[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        \
                       assert_eq!(super::add(2, 2), 4);\n    }\n}\n";
    /// A file the change doesn't touch, with a unit test that always fails.
    const OTHER: &str = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn untouched_fails() {\n        \
                         panic!(\"never run\");\n    }\n}\n";
    /// An integration test file whose test always fails.
    const API: &str = "#[test]\nfn old_api_fails() {\n    panic!(\"never run\");\n}\n";

    async fn run_changed(dir: &Path, base: &str, root: &Path) -> CheckResult {
        run_after(dir, base, None, false, root).await
    }

    /// Runs the check with `base` merged into the commit `passed` it passed on, if there is
    /// one, and with `ci` where the pull request's CI runs the folder's tests.
    async fn run_after(
        dir: &Path,
        base: &str,
        passed: Option<&str>,
        ci: bool,
        root: &Path,
    ) -> CheckResult {
        // A target folder of the test's own, apart from the one this test runs from.
        let env = [(
            "CARGO_TARGET_DIR".to_owned(),
            root.join("target").to_string_lossy().into_owned(),
        )];
        let start = Start {
            commit: base,
            prefix: Path::new(""),
            repo: dir,
            root,
            passed,
        };
        run(
            dir,
            Some(start),
            ci,
            crate::evidence::CHECK_TIMEOUT,
            &env,
            |_| {},
        )
        .await
    }

    /// Issue #1319: a step whose change adds a failing test fails the `changed` check, and
    /// passes once the test is fixed. It runs the unit tests of a source file the change
    /// touches, and of an integration test file it touches only the test functions it adds or
    /// edits: a failing test there that the change doesn't add or edit never runs, nor does a
    /// failing test in a file the change doesn't touch.
    #[tokio::test]
    async fn a_change_that_adds_a_failing_test_fails_the_changed_check_until_it_is_fixed() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let base = package_at(dir);

        let nothing = run_changed(dir, &base, root.path()).await;
        assert!(nothing.passed, "{}", nothing.output);
        assert!(
            nothing.output.starts_with("Nothing to run"),
            "{}",
            nothing.output
        );

        // The change edits the library (whose unit test passes) and adds a failing test to the
        // integration test file whose own test always fails.
        let lib = LIB.replace("a + b\n", "b + a\n");
        std::fs::write(dir.join("src/lib.rs"), &lib).unwrap();
        let added = "\n#[test]\nfn new_api_works() {\n    assert_eq!(sample::add(1, 2), 4);\n}\n";
        std::fs::write(dir.join("tests/api.rs"), format!("{API}{added}")).unwrap();
        let failing = run_changed(dir, &base, root.path()).await;
        assert!(!failing.passed, "{}", failing.output);
        let output = &failing.output;
        assert!(
            output.contains(
                "Ran the 2 tests the change adds or edits, or of the source files \
                             it changes: `tests::adds`, `new_api_works`."
            ),
            "{output}"
        );
        assert!(output.contains("Failed: `new_api_works`."), "{output}");
        assert!(output.contains("test new_api_works ... FAILED"), "{output}");
        assert!(!output.contains("Not found"), "{output}");
        for never in ["old_api_fails", "untouched_fails", "never run"] {
            assert!(!output.contains(never), "{never} ran: {output}");
        }

        std::fs::write(
            dir.join("tests/api.rs"),
            format!("{API}{}", added.replace("4)", "3)")),
        )
        .unwrap();
        let fixed = run_changed(dir, &base, root.path()).await;
        assert!(fixed.passed, "{}", fixed.output);
        assert!(fixed.output.contains("`new_api_works`"), "{}", fixed.output);
        assert!(!fixed.output.contains("Failed"), "{}", fixed.output);

        // A passing namesake in the second target cannot erase the first failure.
        std::fs::write(
            dir.join("src/lib.rs"),
            format!("{lib}\n#[test]\nfn new_api_works() {{ panic!() }}\n"),
        )
        .unwrap();
        let both = run_changed(dir, &base, root.path()).await;
        assert!(
            !both.passed && both.output.contains("Failed: `new_api_works`."),
            "{both:?}"
        );
    }

    /// An edited test in a file that its target's root includes runs, by the name it has there,
    /// and fails the check when it fails.
    #[tokio::test]
    async fn the_changed_check_runs_an_edited_test_of_an_included_file() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        package_at(dir);
        std::fs::create_dir_all(dir.join("tests/ui")).unwrap();
        let ui = "#[cfg(false)]\n#[path = \"ui/pages.rs\"]\nmod pages;\n\
                  use sample::add;\ninclude!(\"ui/pages.rs\");\n";
        let pages = "#[test]\nfn page_adds() {\n    assert_eq!(add(1, 2), 3);\n}\n";
        std::fs::write(dir.join("tests/ui.rs"), ui).unwrap();
        std::fs::write(dir.join("tests/ui/pages.rs"), pages).unwrap();
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-q", "-m", "pages"]);
        let base = git_in(dir, &["rev-parse", "HEAD"]);

        let edited = pages.replace("2), 3)", "2), 4)");
        std::fs::write(dir.join("tests/ui/pages.rs"), edited).unwrap();
        let failing = run_changed(dir, &base, root.path()).await;
        let output = &failing.output;
        assert!(!failing.passed, "{output}");
        assert!(output.contains("Failed: `page_adds`."), "{output}");
        assert!(output.contains("test page_adds ... FAILED"), "{output}");
    }

    #[tokio::test]
    async fn edited_tests_in_a_path_module_and_its_child_fail_changed_by_full_name() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        package_at(dir);
        std::fs::create_dir_all(dir.join("tests/ui")).unwrap();
        let ui = "#[path = \"ui/pages.rs\"] mod pages;\n";
        std::fs::write(dir.join("tests/ui.rs"), ui).unwrap();
        std::fs::write(
            dir.join("tests/web.rs"),
            ui.replace("mod pages", "mod shared"),
        )
        .unwrap();
        let files = [
            ("tests/ui/pages.rs", "mod forms;\n#[test]\nfn loads() {}\n"),
            ("tests/ui/forms.rs", "#[test]\nfn saves() {}\n"),
        ];
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-q", "-m", "pages"]);
        let base = git_in(dir, &["rev-parse", "HEAD"]);
        for (file, text) in files {
            std::fs::write(dir.join(file), text.replace("{}", "{ panic!() }")).unwrap();
        }
        let result = run_changed(dir, &base, root.path()).await;
        let output = &result.output;
        assert!(!result.passed, "{output}");
        assert_eq!(result.exit_code, Some(1), "{output}");
        assert!(output.contains("--test ui "), "{output}");
        assert!(!output.contains("--test web "), "{output}");
        for name in ["pages::loads", "pages::forms::saves"] {
            assert!(
                output.contains(&format!("test {name} ... FAILED")),
                "{output}"
            );
        }
        assert!(!output.contains("Not run"), "{output}");
    }

    /// A target that loads a module only with a feature that is off doesn't have its tests: they
    /// run in one that loads it anyway, or else in the one whose harness turns out to have them.
    #[tokio::test]
    async fn a_failing_test_behind_a_disabled_feature_in_one_target_runs_in_another() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        package_at(dir);
        std::fs::create_dir_all(dir.join("tests/common")).unwrap();
        let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        let load = "#[path = \"common/pages.rs\"]\nmod";
        let legacy = format!("#[cfg(feature = \"legacy\")]\n{load} old;\n");
        let pages = "#[test]\nfn loads() {}\n";
        for (file, text) in [
            (
                "Cargo.toml",
                format!("{manifest}\n[features]\nlegacy = []\n"),
            ),
            ("tests/a.rs", legacy),
            ("tests/b.rs", format!("{load} pages;\n")),
            ("tests/common/pages.rs", pages.to_owned()),
        ] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-q", "-m", "pages"]);
        let base = git_in(dir, &["rev-parse", "HEAD"]);
        let failing = pages.replace("{}", "{ panic!() }");
        std::fs::write(dir.join("tests/common/pages.rs"), failing).unwrap();

        // The second time, no target loads it for certain.
        for (condition, candidates) in [("", 1), ("#[cfg(not(feature = \"legacy\"))]\n", 2)] {
            let b = format!("{condition}{load} pages;\n");
            std::fs::write(dir.join("tests/b.rs"), b).unwrap();
            let targets = targets_of(dir, "tests/common/pages.rs", &mut TestTargets::default());
            assert_eq!(targets.len(), candidates, "{targets:?}");
            let result = run_changed(dir, &base, root.path()).await;
            let output = &result.output;
            assert!(!result.passed, "{output}");
            assert!(output.contains("Failed: `pages::loads`."), "{output}");
            assert!(output.contains("test pages::loads ... FAILED"), "{output}");
            assert!(!output.contains("Not found"), "{output}");
        }
    }

    /// The harness of `a` has a `pages::loads` too, but from another file than the changed one,
    /// which only `b` loads with the feature off.
    #[tokio::test]
    async fn a_test_of_the_same_name_from_another_file_does_not_stop_the_search_for_the_changed_one()
     {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        package_at(dir);
        std::fs::create_dir_all(dir.join("tests/common")).unwrap();
        let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        let (on, off) = (
            "#[cfg(feature = \"legacy\")]\n",
            "#[cfg(not(feature = \"legacy\"))]\n",
        );
        let load = |file: &str| format!("#[path = \"common/{file}.rs\"]\nmod pages;\n");
        let (current, legacy) = (load("current"), load("legacy"));
        let loads = "#[test]\nfn loads() {}\n";
        for (file, text) in [
            (
                "Cargo.toml",
                format!("{manifest}\n[features]\nlegacy = []\n"),
            ),
            ("tests/a.rs", format!("{off}{current}{on}{legacy}")),
            ("tests/b.rs", format!("{off}{legacy}")),
            (
                "tests/common/current.rs",
                format!("{loads}#[test]\nfn saves() {{ panic!() }}\n"),
            ),
            ("tests/common/legacy.rs", loads.to_owned()),
        ] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-q", "-m", "pages"]);
        let base = git_in(dir, &["rev-parse", "HEAD"]);
        let failing = loads.replace("{}", "{ panic!() }");
        let changed = format!("{failing}#[test]\nfn saves() {{}}\n");
        std::fs::write(dir.join("tests/common/legacy.rs"), changed).unwrap();

        let result = run_changed(dir, &base, root.path()).await;
        let output = &result.output;
        assert!(!result.passed, "{output}");
        assert!(output.contains("Failed: `pages::loads`."), "{output}");
        // The other file's, which the change didn't break.
        assert!(
            output.contains("too, so not counted: `pages::saves`."),
            "{output}"
        );

        // No harness has the changed file's tests: those by their names are all there is to run.
        std::fs::write(dir.join("tests/b.rs"), format!("{on}{legacy}")).unwrap();
        let result = run_changed(dir, &base, root.path()).await;
        let output = &result.output;
        assert!(result.passed, "{output}");
        assert!(!output.contains("Not found"), "{output}");
    }

    /// A macro that nothing calls loads no file, and its attributes aren't those of what follows.
    #[tokio::test]
    async fn an_uncalled_macro_does_not_hide_a_shared_files_failing_test() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        package_at(dir);
        std::fs::create_dir_all(dir.join("tests/common")).unwrap();
        let load = "#[path = \"common/pages.rs\"]\nmod pages;\n";
        let uncalled =
            format!("#[allow(unused_macros)]\nmacro_rules! pages {{ () => {{ {load} }}; }}\n");
        let before = "#[cfg(false)]\nmacro_rules! none { () => {}; }\n";
        let pages = "#[test]\nfn loads() {}\n";
        for (file, text) in [
            ("tests/a.rs", uncalled),
            ("tests/b.rs", format!("{before}{load}")),
            ("tests/common/pages.rs", pages.to_owned()),
        ] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-q", "-m", "pages"]);
        let base = git_in(dir, &["rev-parse", "HEAD"]);
        let failing = pages.replace("{}", "{ panic!() }");
        std::fs::write(dir.join("tests/common/pages.rs"), failing).unwrap();

        let result = run_changed(dir, &base, root.path()).await;
        let output = &result.output;
        assert!(!result.passed, "{output}");
        assert!(output.contains("Failed: `pages::loads`."), "{output}");
        assert!(!output.contains("--test a "), "{output}");
    }

    /// Cargo loads the children of an inline module from the folder a feature gives it, also in
    /// a file whose modules are in a folder of its name.
    #[tokio::test]
    async fn a_failing_test_in_the_folder_a_feature_gives_an_inline_module_fails_changed() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        package_at(dir);
        for folder in ["tests/alternate", "tests/parts/alternate"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        let group =
            "#[cfg_attr(feature = \"alt\", path = \"alternate\")]\nmod group { mod pages; }\n";
        let pages = "#[test]\nfn loads() {}\n";
        let files = ["tests/alternate/pages.rs", "tests/parts/alternate/pages.rs"];
        for (file, text) in [
            (
                "Cargo.toml",
                format!("{manifest}\n[features]\ndefault = [\"alt\"]\nalt = []\n"),
            ),
            ("tests/ui.rs", format!("{group}mod parts;\n")),
            ("tests/parts/mod.rs", "mod outer;\n".to_owned()),
            ("tests/parts/outer.rs", group.to_owned()),
            (files[0], pages.to_owned()),
            (files[1], pages.to_owned()),
        ] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-q", "-m", "pages"]);
        let base = git_in(dir, &["rev-parse", "HEAD"]);
        for file in files {
            std::fs::write(dir.join(file), pages.replace("{}", "{ panic!() }")).unwrap();
        }
        let result = run_changed(dir, &base, root.path()).await;
        let output = &result.output;
        assert!(!result.passed, "{output}");
        for name in ["group::pages::loads", "parts::outer::group::pages::loads"] {
            assert!(
                output.contains(&format!("test {name} ... FAILED")),
                "{output}"
            );
        }
        assert!(!output.contains("Not run"), "{output}");
    }

    #[tokio::test]
    async fn the_card_reports_orphan_tests_alone_and_alongside_passes_and_failures() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let base = package_at(dir);
        std::fs::create_dir_all(dir.join("tests/parts")).unwrap();
        std::fs::write(dir.join("tests/parts/helper.rs"), "fn helper() {}").unwrap();
        let file = "tests/parts/out of memory.rs";
        std::fs::write(dir.join(file), "#[test]\nfn lost() {}").unwrap();
        for (body, passed) in [("", true), ("{}", true), ("{ panic!() }", false)] {
            if !body.is_empty() {
                let test = format!("#[test]\nfn found() {body}\n");
                std::fs::write(dir.join("tests/ui.rs"), test).unwrap();
            }
            let result = run_changed(dir, &base, root.path()).await;
            assert_eq!(result.passed, passed, "{}", result.output);
            assert_eq!(result.stop_reason(), None, "{}", result.output);
            assert!(!really_passed(&result));
            if !body.is_empty() {
                assert!(result.output.contains("`found`"), "{}", result.output);
                assert!(!result.output.contains("Not found"), "{}", result.output);
            }
            let log = crate::step_activity::AttemptLog::new(None, Some(1));
            log.check(&result, if passed { "passed" } else { "failed" });
            let line = &log.snapshot().lines[0];
            assert_eq!(line.ok, Some(passed));
            assert!(line.text.contains(file), "{line:?}");
            assert!(line.text.contains("no Cargo target"), "{line:?}");
            assert!(!line.text.contains("helper.rs"), "{line:?}");
        }
    }

    /// Issue #1319: a test that fails with the change and on the commit the step started from
    /// too doesn't fail the `changed` check, which says so and names it; one the change made
    /// fail does.
    #[tokio::test]
    async fn a_test_that_fails_without_the_change_too_does_not_fail_the_changed_check() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let base = package_at(dir);
        // The change touches the file whose unit test always fails.
        std::fs::write(
            dir.join("src/other.rs"),
            format!("{OTHER}\npub fn more() {{}}\n"),
        )
        .unwrap();
        let anyway = run_changed(dir, &base, root.path()).await;
        assert!(anyway.passed, "{}", anyway.output);
        let short: String = base.chars().take(12).collect();
        assert!(
            anyway.output.contains(&format!(
                "Failed on the commit the step started from (`{short}`) too, so not counted: \
                 `other::tests::untouched_fails`."
            )),
            "{}",
            anyway.output
        );

        // A test that passed on that commit and fails with the change counts.
        let broken = LIB.replace("a + b\n", "a * b + 1\n");
        std::fs::write(dir.join("src/lib.rs"), broken).unwrap();
        let counted = run_changed(dir, &base, root.path()).await;
        assert!(!counted.passed, "{}", counted.output);
        assert!(
            counted.output.contains("Failed: `tests::adds`."),
            "{}",
            counted.output
        );
        assert!(
            counted
                .output
                .contains("too, so not counted: `other::tests::untouched_fails`."),
            "{}",
            counted.output
        );
    }

    /// Issue #4668: after a merge of the base, the check selects the change's own tests in the
    /// files the merge changed too, and the test the merge changed in one of them; not the
    /// change's tests in its other files, nor any other test the merge brings.
    #[test]
    fn after_a_merge_only_tests_of_files_the_change_and_the_merge_both_changed_are_selected() {
        let dir = tempfile::tempdir().unwrap();
        let files = [("a", 2), ("b", 2), ("c", 2)];
        let mut change = suite(dir.path(), &files, &["a", "b"]);
        let mut merged = suite(dir.path(), &files, &["a", "c"]);
        let test = |name: &str, body: &str| format!("#[test]\nfn {name}() {{{body}}}\n");
        let (old, mine) = (test("old", ""), test("mine", ""));
        let (theirs, edited) = (test("theirs", ""), test("theirs", " let _ = 1; "));
        std::fs::create_dir_all(dir.path().join("tests")).unwrap();
        let now = format!("{old}{edited}{mine}");
        for (file, text) in [("api", now.as_str()), ("base", &theirs)] {
            std::fs::write(dir.path().join(format!("tests/{file}.rs")), text).unwrap();
        }
        change.push(FileChange {
            path: "tests/api.rs".into(),
            before: Some(format!("{old}{edited}")),
            after: Some(now.clone()),
        });
        merged.push(FileChange {
            path: "tests/api.rs".into(),
            before: Some(format!("{old}{theirs}{mine}")),
            after: Some(now),
        });
        merged.push(FileChange {
            path: "tests/base.rs".into(),
            before: None,
            after: Some(theirs),
        });
        let selected: Vec<(String, bool)> = select_after_merge(dir.path(), &change, &merged)
            .tests
            .into_iter()
            .map(|t| (t.name, t.added))
            .collect();
        let expected = [
            ("a::tests::t0", false),
            ("a::tests::t1", false),
            ("mine", true),
            ("theirs", false),
        ];
        assert_eq!(
            selected,
            expected.map(|(name, added)| (name.to_owned(), added))
        );
    }

    /// Issue #4668: the 10 minute estimate applies to what is selected after a merge, not to
    /// the change's whole selection.
    #[test]
    fn the_ten_minute_estimate_applies_to_what_is_selected_after_a_merge() {
        let dir = tempfile::tempdir().unwrap();
        let change = suite(dir.path(), &[("a", 1), ("b", 1)], &["a", "b"]);
        let times = test_times(&[
            ("src/lib.rs", "a::tests::t0", 4 * MINUTE),
            ("src/lib.rs", "b::tests::t0", 11 * MINUTE),
        ]);
        let ci = ci(times, 1);
        assert!(
            choose(dir.path(), &change, Some(&ci))
                .left_to_ci
                .unwrap()
                .contains("an estimated 15 min")
        );
        let small = choose_after_merge(dir.path(), &change, &change[..1], Some(&ci));
        assert_eq!((small.selection.tests.len(), small.left_to_ci), (1, None));
        let large = choose_after_merge(dir.path(), &change, &change[1..], Some(&ci));
        let left = large.left_to_ci.unwrap();
        assert!(
            left.starts_with("left to CI: changed selects 1 of 2 tests (an estimated 11 min"),
            "{left}"
        );
    }

    /// Only a check changed that ran tests and passed counts as a pass to select from after a
    /// merge: not a failed or stopped one, one left to CI, or one with nothing to run.
    #[test]
    fn only_a_check_changed_that_ran_and_passed_is_a_real_pass() {
        let result = |output: &str| CheckResult {
            name: CHANGED.to_owned(),
            command: format!("built-in {CHANGED}"),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1,
            output: output.to_owned(),
            cost: None,
        };
        let ran = result("Ran the 1 test the change adds or edits: `adds`.");
        assert!(really_passed(&ran));
        let failed = CheckResult {
            passed: false,
            exit_code: Some(1),
            ..ran.clone()
        };
        let stopped = CheckResult {
            passed: false,
            exit_code: None,
            ..ran.clone()
        };
        let timed_out = CheckResult {
            timed_out_to_ci: true,
            ..ran.clone()
        };
        let another = CheckResult {
            name: "test".to_owned(),
            ..ran
        };
        let left = result(&format!("{LEFT_TO_CI}3 of 50 tests"));
        let nothing = result(&format!("{NOTHING_TO_RUN}the change adds no Rust test"));
        for none in [failed, stopped, timed_out, another, left, nothing] {
            assert!(!really_passed(&none), "{none:?}");
        }
    }

    /// [`package_at`] with a change to the library and the integration tests, whose commit is
    /// checked out, and a base that has since edited `file` with `edit`: the commits of the
    /// change and of the base.
    fn change_and_base(dir: &Path, file: &str, edit: impl Fn(&str) -> String) -> (String, String) {
        let start = package_at(dir);
        let commit = || {
            git_in(dir, &["commit", "-q", "-a", "-m", "work"]);
            git_in(dir, &["rev-parse", "HEAD"])
        };
        let text = std::fs::read_to_string(dir.join(file)).unwrap();
        std::fs::write(dir.join(file), edit(&text)).unwrap();
        let base = commit();
        git_in(dir, &["checkout", "-q", "--detach", &start]);
        std::fs::write(dir.join("src/lib.rs"), LIB.replace("a + b\n", "b + a\n")).unwrap();
        let added = "\n#[test]\nfn new_api_works() {\n    assert_eq!(sample::add(1, 2), 3);\n}\n";
        std::fs::write(dir.join("tests/api.rs"), format!("{API}{added}")).unwrap();
        (commit(), base)
    }

    /// The base's edit of the library, which the change's own edit doesn't conflict with.
    fn documented(lib: &str) -> String {
        format!("//! A sample.\n\n{lib}")
    }

    /// Issue #4668: where only the base was merged in since the check passed, it runs only what
    /// the merge changed and says so; once the change is edited, it selects as on a first pass.
    /// So it does where no CI runs the tests it would leave out.
    #[tokio::test]
    async fn after_a_merge_the_check_runs_only_what_the_merge_changed_and_says_so() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let (passed, base) = change_and_base(dir, "src/lib.rs", documented);
        git_in(dir, &["merge", "-q", "--no-edit", &base]);
        let alone = run_after(dir, &base, Some(&passed), false, root.path()).await;
        assert!(alone.passed, "{}", alone.output);
        assert!(
            (alone.output).contains("Ran the 2 tests the change adds or edits")
                && !alone.output.contains("merge"),
            "{}",
            alone.output
        );
        // Cargo wrote it, which would make it another change.
        std::fs::remove_file(dir.join("Cargo.lock")).unwrap();
        let merged = run_after(dir, &base, Some(&passed), true, root.path()).await;
        assert!(merged.passed && really_passed(&merged), "{merged:?}");
        let note = format!(
            "Selected only what the merge of the base changed since `{}`, where this check passed \
             on the same change",
            &passed[..12]
        );
        for part in [
            "Ran the 1 test of the files that both the change and the merge of the base changed: \
             `tests::adds`.",
            &note,
        ] {
            assert!(merged.output.contains(part), "{}", merged.output);
        }

        let api = std::fs::read_to_string(dir.join("tests/api.rs")).unwrap();
        std::fs::write(dir.join("tests/api.rs"), format!("{api}\n// Edited.\n")).unwrap();
        let edited = run_after(dir, &base, Some(&passed), true, root.path()).await;
        assert!(edited.passed, "{}", edited.output);
        assert!(
            edited
                .output
                .contains("Ran the 2 tests the change adds or edits"),
            "{}",
            edited.output
        );
        assert!(!edited.output.contains("merge"), "{}", edited.output);
    }

    /// Issue #4668: a merge that changed no file of the change's runs no test, though it
    /// changed a file whose test fails, and the check says so.
    #[tokio::test]
    async fn a_merge_that_changed_none_of_the_changes_files_runs_no_test_and_says_so() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let more = |other: &str| format!("{other}\npub fn more() {{}}\n");
        let (passed, base) = change_and_base(dir, "src/other.rs", more);
        git_in(dir, &["merge", "-q", "--no-edit", &base]);
        let merged = run_after(dir, &base, Some(&passed), true, root.path()).await;
        assert!(merged.passed && really_passed(&merged), "{merged:?}");
        assert!(
            merged.output.starts_with(
                "Ran no test: the merge of the base changed no file with the change's tests.\n\
                 Selected only what the merge of the base changed since `"
            ),
            "{}",
            merged.output
        );
    }

    /// Issue #4668: the check selects from what a merge changed only when the checkout is
    /// exactly Git's merge of the base into the commit it passed on: not with an edit or a new
    /// file since, a conflict someone resolved, or a commit Git doesn't have.
    #[tokio::test]
    async fn a_change_that_differs_or_cannot_be_compared_is_selected_as_on_a_first_pass() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let (passed, base) = change_and_base(dir, "src/lib.rs", documented);
        git_in(dir, &["merge", "-q", "--no-edit", &base]);
        let merged = merged_since(dir, &passed, &base).await.unwrap();
        let paths: Vec<&str> = merged.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["src/lib.rs"]);

        assert_eq!(merged_since(dir, &"0".repeat(40), &base).await, None);
        let new = dir.join("notes.txt");
        std::fs::write(&new, "new\n").unwrap();
        assert_eq!(merged_since(dir, &passed, &base).await, None);
        std::fs::remove_file(new).unwrap();
        assert!(merged_since(dir, &passed, &base).await.is_some());
        // An edit counts whether it is committed or not.
        std::fs::write(dir.join("src/other.rs"), "").unwrap();
        assert_eq!(merged_since(dir, &passed, &base).await, None);
        git_in(dir, &["commit", "-q", "-a", "-m", "edit"]);
        assert_eq!(merged_since(dir, &passed, &base).await, None);

        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let theirs = |lib: &str| lib.replace("a + b\n", "a.wrapping_add(b)\n");
        let (passed, base) = change_and_base(dir, "src/lib.rs", theirs);
        git_in(dir, &["merge", "-q", "-X", "ours", "--no-edit", &base]);
        assert_eq!(merged_since(dir, &passed, &base).await, None);
    }

    /// Issue #4668: a merge that changes the dependencies, a build script, Cargo's
    /// configuration or the toolchain can break any of the change's tests, though it changed
    /// none of their files: the check then selects as on a first pass.
    #[tokio::test]
    async fn a_merge_that_changes_how_the_tests_are_built_is_selected_as_on_a_first_pass() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let (passed, base) = change_and_base(dir, "src/lib.rs", documented);
        for (file, builds) in [
            ("Cargo.toml", true),
            ("Cargo.lock", true),
            ("core/Cargo.toml", true),
            ("core/build.rs", true),
            (".cargo/config.toml", true),
            ("rust-toolchain.toml", true),
            ("docs/Cargo.md", false),
        ] {
            git_in(dir, &["checkout", "-q", "--detach", &base]);
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            std::fs::write(&path, format!("{text}\n# More.\n")).unwrap();
            git_in(dir, &["add", "-A", "-f"]);
            git_in(dir, &["commit", "-q", "-m", file]);
            let base = git_in(dir, &["rev-parse", "HEAD"]);
            git_in(dir, &["checkout", "-q", "--detach", &passed]);
            git_in(dir, &["merge", "-q", "--no-edit", &base]);
            let merged = merged_since(dir, &passed, &base).await;
            assert_eq!(merged.is_none(), builds, "{file}: {merged:?}");
        }
    }

    /// Issue #3365: the build of the test binaries doesn't count against the tests' time, so a
    /// build slower than that time no longer times the tests out; and the build has a limit of
    /// its own, so one that hangs still stops, saying the build timed out.
    #[tokio::test]
    async fn a_slow_build_no_longer_cuts_the_changed_checks_tests_time_and_a_hung_one_stops() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let base = package_at(dir);
        // Each build of the package takes at least 15 s, longer than the tests' 10 s.
        std::fs::write(
            dir.join("build.rs"),
            "fn main() {\n    std::thread::sleep(std::time::Duration::from_secs(15));\n}\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/lib.rs"), LIB.replace("a + b\n", "b + a\n")).unwrap();
        let env = [(
            "CARGO_TARGET_DIR".to_owned(),
            root.path().join("target").to_string_lossy().into_owned(),
        )];
        let changed = async |build: u64| {
            let start = Start {
                commit: &base,
                prefix: Path::new(""),
                repo: dir,
                root: root.path(),
                passed: None,
            };
            let limits = Limits {
                build: Duration::from_secs(build),
                tests: Duration::from_secs(10),
            };
            run_limited(
                CheckSlots::for_user().as_ref(),
                dir,
                Some(start),
                false,
                limits,
                &env,
                &mut Builds::default(),
                |_| {},
            )
            .await
        };

        std::fs::create_dir(dir.join("tests/parts")).unwrap();
        let orphan = "tests/parts/orphan.rs";
        std::fs::write(dir.join(orphan), "#[test] fn lost() {}").unwrap();
        let (mut hung, _) = changed(3).await;
        assert!(unmapped_note(&hung).unwrap().contains(orphan));
        assert_eq!(
            hung.stop_reason().as_deref(),
            Some("check changed timed out after 3s building the tests"),
            "{}",
            hung.output
        );
        hung.leave_timeout_to_ci();
        assert!(hung.timed_out_for_ci(), "{}", hung.output);

        let (slow, _) = changed(600).await;
        assert!(slow.passed, "{}", slow.output);
        assert!(slow.millis >= 15_000, "{}", slow.millis);
        assert!(slow.output.contains("`tests::adds`"), "{}", slow.output);
    }

    /// Issue #3365: when a test fails and another then hangs in the same run of check changed,
    /// the check fails on the failed test once the run times out, and isn't left to the pull
    /// request's CI as a timeout.
    #[tokio::test]
    async fn a_test_that_fails_before_another_hangs_in_the_same_run_fails_check_changed() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let base = package_at(dir);
        let lib = LIB.replace(
            "mod tests {\n",
            "mod tests {\n    #[test]\n    fn fails() {\n        panic!(\"it fails\");\n    }\n\n    \
             #[test]\n    fn hangs() {\n        \
             std::thread::sleep(std::time::Duration::from_secs(600));\n    }\n\n",
        );
        std::fs::write(dir.join("src/lib.rs"), lib).unwrap();
        let env = [(
            "CARGO_TARGET_DIR".to_owned(),
            root.path().join("target").to_string_lossy().into_owned(),
        )];
        let start = Start {
            commit: &base,
            prefix: Path::new(""),
            repo: dir,
            root: root.path(),
            passed: None,
        };
        let limits = Limits {
            build: crate::evidence::CHECK_TIMEOUT,
            tests: Duration::from_secs(10),
        };
        let (mut result, _) = run_limited(
            CheckSlots::for_user().as_ref(),
            dir,
            Some(start),
            false,
            limits,
            &env,
            &mut Builds::default(),
            |_| {},
        )
        .await;
        assert_eq!(result.stop_reason(), None, "{}", result.output);
        assert!(!result.passed, "{}", result.output);
        for part in ["Failed: `tests::fails`.", "running the tests"] {
            assert!(result.output.contains(part), "{}", result.output);
        }
        result.leave_timeout_to_ci();
        assert!(result.blocks(true), "{}", result.output);
    }

    /// The times read from `lines`, each a second after the one before, of a run in the
    /// package `package`, which the time limit stopped a second after the last if `stopped`.
    fn read(lines: &str, package: Option<&str>, stopped: bool, dir: &Path) -> TestRun {
        let mut at = Instant::now();
        let mut output = TestOutput::default();
        for line in lines.lines() {
            at += Duration::from_secs(1);
            output.line(line, at);
        }
        let stopped = stopped.then(|| at + Duration::from_secs(1));
        output.times(package, stopped, 2).run("test", dir)
    }

    /// A folder with a package at its root and another, `app-core`, in `core`.
    fn two_packages() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (file, text) in [
            ("Cargo.toml", "[workspace]\n\n[package]\nname = \"app\"\n"),
            ("src/lib.rs", ""),
            ("tests/api.rs", ""),
            ("core/Cargo.toml", "[package]\nname = 'app-core'\n"),
            ("core/src/lib.rs", ""),
            ("core/tests/api.rs", ""),
            ("core/tests/wide/main.rs", ""),
        ] {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    const UNITS: &str = "    Finished `test` profile [unoptimized] target(s) in 9.00s
     Running unittests src/lib.rs (target/debug/deps/app-1f2e3d4c5b6a7988)

running 3 tests
test tests::later ... ignored, needs a network
test tests::panics - should panic ... ok
test tests::adds ... FAILED

failures:

---- tests::adds stdout ----
     Running tests/api.rs (target/debug/deps/api-1f2e3d4c5b6a7988)
running 1 test
test inner ... ok

failures:
    tests::adds

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 1.25s
";
    const CORE: &str = r"     Running unittests src\lib.rs (target\debug\deps\app_core-aa2e3d4c5b6a7988.exe)

running 1 test
test tests::core ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 0.50s
";

    /// Issue #4668: `cargo test`'s output gives each binary's time, by its root file in the
    /// folder, and of each test how soon it had finished; what a failed test printed doesn't
    /// count as the harness's lines. The documentation's tests are no binary's.
    #[test]
    fn cargo_test_output_gives_the_time_of_each_binary_and_how_soon_each_test_finished() {
        let dir = two_packages();
        let docs = "   Doc-tests app\n\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; \
                    0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let run = read(&format!("{UNITS}{CORE}{docs}"), None, false, dir.path());
        let check = run.check.unwrap();
        assert_eq!(check.binaries, ["core/src/lib.rs", "src/lib.rs"]);
        assert!(!check.at_least && check.failed);
        // From the first binary's line to the last one's result, a second for each line.
        let lines = UNITS.lines().count() + CORE.lines().count();
        assert_eq!(check.millis, (lines as u64 - 2) * 1000);

        let [units, core] = run.binaries.as_slice() else {
            panic!("{:?}", run.binaries);
        };
        assert_eq!(units.name, "src/lib.rs");
        let time = units.time.as_ref().unwrap();
        assert_eq!((time.millis, time.tests), (1250, 2));
        assert!(time.whole && !time.at_least && units.all_named);
        let tests: Vec<(&str, Option<Took>)> =
            units.tests.iter().map(|(n, t)| (n.as_str(), *t)).collect();
        // Their lines came after 5 and 6 s, but the binary took 1.25 s.
        let within = Some(Took::Within(1260));
        assert_eq!(
            tests,
            [
                // It failed, which can be sooner than it takes.
                ("tests::adds", None),
                ("tests::later", None),
                ("tests::panics", within)
            ]
        );
        assert_eq!(core.name, "core/src/lib.rs");
        assert!(!core.time.as_ref().unwrap().whole && !core.all_named);
    }

    /// Issue #4668: nextest's output gives each test's own time, and a binary's tests are all
    /// named only when it ended and named as many as there are.
    #[test]
    fn nextest_output_gives_each_tests_own_time() {
        let dir = two_packages();
        let lines = "    Starting 4 tests across 3 binaries (1 test skipped)
        PASS [   0.004s] (1/4) app tests::adds
        SLOW [> 60.000s] app-core::wide waits
        FAIL [   1.500s] (2/4) app-core::api fails
        PASS [  61.000s] (3/4) app-core::wide waits
        PASS [   0.001s] (4/4) other gone
     Summary [  62.000s] 4 tests run: 3 passed, 1 failed, 1 skipped
";
        let run = read(lines, None, false, dir.path());
        let took: Vec<(&str, &str, Option<Took>)> = run
            .binaries
            .iter()
            .flat_map(|b| {
                b.tests
                    .iter()
                    .map(|(n, t)| (b.name.as_str(), n.as_str(), *t))
            })
            .collect();
        assert_eq!(
            took,
            [
                ("src/lib.rs", "tests::adds", Some(Took::Itself(4))),
                ("core/tests/api.rs", "fails", None),
                (
                    "core/tests/wide/main.rs",
                    "waits",
                    Some(Took::Itself(61_000))
                ),
            ]
        );
        assert!(
            run.binaries
                .iter()
                .all(|b| b.time.is_none() && !b.all_named)
        );
        // A binary it can't tell the file of: the run's list of binaries would lack it.
        assert_eq!(run.check, None);

        let all = lines.replace(
            "4 tests run: 3 passed, 1 failed, 1 skipped",
            "3 tests run: 2 passed, 1 failed, 0 skipped",
        );
        let all = all.replace("        PASS [   0.001s] (4/4) other gone\n", "");
        let run = read(&all, None, false, dir.path());
        assert!(run.binaries.iter().all(|b| b.all_named));
        let check = run.check.unwrap();
        assert!(check.failed && check.millis == 5_000, "{check:?}");
    }

    /// Issue #4668: nextest names a program, not its file, so its times go to the file the
    /// manifest gives that name, or that Cargo finds by it. `src/main.rs` is no other program's:
    /// one whose file isn't known records nothing, and the primary program keeps its tests.
    #[test]
    fn nextest_times_of_a_program_go_to_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let package = "[package]\nname = \"app\"\n";
        let helper = "\n[[bin]] # Not under src/bin.\nname = \"helper\"\npath = \
                      \"./tools/helper.rs\"\n\n[dependencies]\npath = \"src/main.rs\"\n";
        let renamed = "\n[[bin]]\npath = 'src/main.rs'\nname = 'cli'\n";
        for (file, text) in [
            ("src/main.rs", ""),
            ("src/bin/found.rs", ""),
            ("src/bin/helper.rs", ""),
            ("tools/helper.rs", ""),
        ] {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let main = "src/main.rs";
        for (tables, bin, file) in [
            (helper, "helper", Some("tools/helper.rs")),
            (helper, "found", Some("src/bin/found.rs")),
            (helper, "app", Some(main)),
            (helper, "other", None),
            (renamed, "cli", Some(main)),
            // A form of the manifest it doesn't read.
            ("\n[[ bin ]]\nname = \"cli\"\n", "cli", None),
        ] {
            let manifest = format!("{package}{tables}");
            std::fs::write(dir.path().join("Cargo.toml"), manifest).unwrap();
            let home = tempfile::tempdir().unwrap();
            let earlier =
                crate::check_history::testing::tests_took(&[(main, "tests::kept", MINUTE)]);
            TestTimes::record(home.path(), "app", earlier, |_| true).unwrap();
            let lines = format!(
                "    Starting 1 test across 1 binary\n        PASS [   0.004s] (1/1) \
                 app::bin/{bin} tests::adds\n     Summary [   0.005s] 1 test run: 1 passed, 0 \
                 skipped\n"
            );
            let run = read(&lines, None, false, dir.path());
            let names: Vec<&str> = run.binaries.iter().map(|b| b.name.as_str()).collect();
            assert_eq!(names, Vec::from_iter(file), "{bin}");
            assert_eq!(run.check.is_some(), file.is_some(), "{bin}");
            TestTimes::record(home.path(), "app", run, |_| true).unwrap();
            let times = TestTimes::load(home.path(), "app");
            let kept = times.binaries[main].tests.contains_key("tests::kept");
            assert_eq!(kept, file != Some(main), "{bin}");
        }
    }

    /// Issue #4668: how soon a test failed isn't recorded as what it takes, whichever runner
    /// ran it: a slow test that fails at once keeps its times.
    #[test]
    fn a_failed_tests_time_is_not_recorded_as_what_it_takes() {
        let dir = two_packages();
        let cargo = "     Running unittests src/lib.rs (target/debug/deps/app-1f2e3d4c5b6a7988)
running 2 tests
test tests::adds ... ok
test tests::slow ... FAILED
test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
";
        let nextest = "    Starting 2 tests across 1 binary
        PASS [   0.004s] (1/2) app tests::adds
        FAIL [   0.001s] (2/2) app tests::slow
     Summary [   0.005s] 2 tests run: 1 passed, 1 failed, 0 skipped
";
        for lines in [cargo, nextest] {
            let home = tempfile::tempdir().unwrap();
            let slow = [("src/lib.rs", "tests::slow", 12 * MINUTE)];
            let earlier = crate::check_history::testing::tests_took(&slow);
            TestTimes::record(home.path(), "app", earlier, |_| true).unwrap();
            for _ in 0..3 {
                let run = read(lines, None, false, dir.path());
                assert!(run.check.as_ref().unwrap().failed, "{run:?}");
                TestTimes::record(home.path(), "app", run, |_| true).unwrap();
            }
            let times = TestTimes::load(home.path(), "app");
            let tests = &times.binaries["src/lib.rs"].tests;
            assert_eq!(tests["tests::slow"].millis, [12 * MINUTE], "{lines}");
            let adds = &tests["tests::adds"];
            assert_eq!(adds.millis.len() + adds.within.len(), 3, "{lines}");
        }
    }

    /// Issue #4668: a nextest run drops the recorded times of the tests that are gone only when
    /// it named every test there is. It keeps those of a test it skipped, which it doesn't
    /// name, and of one it stopped, whose time so far isn't recorded as what it takes.
    #[test]
    fn a_nextest_run_keeps_the_times_of_skipped_and_stopped_tests() {
        let dir = two_packages();
        let kept = |stopped: &str, counts: &str| -> Vec<(String, Vec<u64>)> {
            let home = tempfile::tempdir().unwrap();
            let earlier = crate::check_history::testing::tests_took(&[
                ("src/lib.rs", "tests::adds", 7),
                ("src/lib.rs", "tests::gone", 8),
                ("src/lib.rs", "tests::slow", 9),
            ]);
            TestTimes::record(home.path(), "app", earlier, |_| true).unwrap();
            let lines = format!(
                "    Starting 2 tests across 1 binary\n        PASS [   0.004s] (1/2) app \
                 tests::adds\n{stopped}     Summary [  60.000s] {counts}\n"
            );
            let run = read(&lines, None, false, dir.path());
            TestTimes::record(home.path(), "app", run, |_| true).unwrap();
            let times = TestTimes::load(home.path(), "app");
            let tests = times.binaries["src/lib.rs"].tests.iter();
            tests
                .map(|(name, time)| (name.clone(), time.millis.clone()))
                .collect()
        };
        let adds = ("tests::adds".to_owned(), vec![7, 4]);
        let gone = ("tests::gone".to_owned(), vec![8]);
        let slow = ("tests::slow".to_owned(), vec![9]);
        for status in ["TIMEOUT", "ABORT", "SIGSEGV"] {
            let line = format!("     {status} [  60.000s] (2/2) app tests::slow\n");
            let run = kept(&line, "2 tests run: 1 passed, 1 failed, 0 skipped");
            assert_eq!(run, [adds.clone(), slow.clone()], "{status}");
        }
        let all = [adds, gone, slow];
        assert_eq!(kept("", "1 test run: 1 passed, 1 skipped"), all);
        // A status it doesn't know leaves a test unnamed.
        let line = "     UNKNOWN [  60.000s] (2/2) app tests::slow\n";
        let run = kept(line, "2 tests run: 1 passed, 1 failed, 0 skipped");
        assert_eq!(run, all);
    }

    /// Issue #4668: output that doesn't say which binary its lines are of, or whose counts
    /// don't add up, records no time for it, nor a run that would leave a binary out.
    #[test]
    fn test_output_that_cannot_be_read_records_nothing_wrong() {
        let dir = two_packages();
        let nothing = |lines: &str| {
            let run = read(lines, None, false, dir.path());
            assert!(run.check.is_none(), "{lines}: {run:?}");
            run.binaries
        };
        for lines in [
            "",
            "error: could not compile `app`\n",
            "running 9999999999999999999999 tests\ntest result: ok. x\n",
            // Quiet output, which names no binary.
            "\nrunning 1 test\n.\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 \
             filtered out; finished in 0.10s\n",
            // A binary without the test harness, before one with it.
            &format!("     Running tests/api.rs (target/debug/deps/api-1f)\n{CORE}"),
            // The lines of a test's own cargo test inside its harness's.
            &CORE.replace("test tests::core", &format!("{CORE}test tests::core")),
            // Two packages have such a file.
            &CORE.replace(r"unittests src\lib.rs", r"tests\api.rs"),
            // One test's line is missing.
            &CORE.replace("running 1 test", "running 2 tests"),
            // It crashed.
            CORE.split("test result").next().unwrap(),
        ] {
            let binaries = nothing(lines);
            assert!(binaries.is_empty(), "{lines}: {binaries:?}");
        }
        // What the other binary said still counts.
        let crashed = CORE.split("test result").next().unwrap();
        let binaries = nothing(&format!("{UNITS}{crashed}"));
        assert_eq!(binaries.len(), 1);
        assert_eq!(binaries[0].name, "src/lib.rs");
    }

    /// Issue #4668: a run the time limit stopped gives the times of the tests that finished,
    /// and of the binary that hadn't, that it takes at least as long as it had run; it names
    /// no test as gone.
    #[test]
    fn output_a_time_limit_cut_gives_the_finished_tests_and_a_least_time() {
        let dir = two_packages();
        let cut = "     Running tests/api.rs (target/debug/deps/api-1f2e3d4c5b6a7988)
running 3 tests
test quick ... ok
test slow has been running for over 60 seconds
";
        let run = read(&format!("{UNITS}{cut}"), Some(""), true, dir.path());
        let check = run.check.unwrap();
        assert!(check.at_least);
        assert_eq!(check.binaries, ["src/lib.rs", "tests/api.rs"]);
        let lines = UNITS.lines().count() + cut.lines().count();
        assert_eq!(check.millis, (lines as u64 + 1 - 2) * 1000);
        let time = run.binaries[0].time.as_ref().unwrap();
        assert!(!time.at_least && time.millis == 1250);
        let api = &run.binaries[1];
        let time = api.time.as_ref().unwrap();
        assert!(time.at_least && !time.whole && !api.all_named);
        assert_eq!((time.millis, time.tests), (3_000, 3));
        let quick = BTreeMap::from([("quick".to_owned(), Some(Took::Within(2_000)))]);
        assert_eq!(api.tests, quick);
    }

    /// Check slots of a Proofkin home of the test's own, whose test times it can read.
    fn slots_in(home: &Path) -> CheckSlots {
        CheckSlots {
            home: home.to_owned(),
            gauge: None,
            ..CheckSlots::for_user().unwrap()
        }
    }

    /// Runs check changed with the time limit `tests` for its tests, and with `ci` where the
    /// pull request's CI runs the folder's.
    async fn changed_within(
        slots: &CheckSlots,
        dir: &Path,
        base: &str,
        root: &Path,
        tests: Duration,
        ci: bool,
    ) -> CheckResult {
        let env = [(
            "CARGO_TARGET_DIR".to_owned(),
            root.join("target").to_string_lossy().into_owned(),
        )];
        let start = Start {
            commit: base,
            prefix: Path::new(""),
            repo: dir,
            root,
            passed: None,
        };
        let limits = Limits {
            build: crate::evidence::CHECK_TIMEOUT,
            tests,
        };
        let mut builds = Builds::default();
        let slots = Ok(slots);
        run_limited(
            slots,
            dir,
            Some(start),
            ci,
            limits,
            &env,
            &mut builds,
            |_| {},
        )
        .await
        .0
    }

    /// Issue #4668: a run of `changed`, which runs its tests while it has no times to estimate
    /// from, records the times of its binaries and tests, and its own with the binaries it ran;
    /// one of the folder's `test` check records those of the whole suite, for the same folder,
    /// and drops a test and a binary that no longer exist. A run of `changed` drops no binary.
    /// A test that failed has no time.
    #[tokio::test]
    async fn runs_of_changed_and_of_test_record_how_long_their_tests_took() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let home = tempfile::tempdir().unwrap();
        let slots = slots_in(home.path());
        let dir = repo.path();
        package_at(dir);
        // The tests of the files the change leaves alone pass here, but for one.
        let passes = "\n#[test]\nfn old_api_works() {}\n";
        std::fs::write(dir.join("tests/api.rs"), format!("{API}{passes}")).unwrap();
        let other = OTHER.replace("panic!(\"never run\");", "");
        std::fs::write(dir.join("src/other.rs"), other).unwrap();
        git_in(dir, &["commit", "-q", "-a", "-m", "pass"]);
        let base = git_in(dir, &["rev-parse", "HEAD"]);
        let folder = times_folder(dir).await;
        let tests = |times: &TestTimes, binary: &str| -> Vec<String> {
            times.binaries[binary].tests.keys().cloned().collect()
        };

        std::fs::write(dir.join("src/lib.rs"), LIB.replace("a + b\n", "b + a\n")).unwrap();
        let limit = crate::evidence::CHECK_TIMEOUT;
        let result = changed_within(&slots, dir, &base, root.path(), limit, true).await;
        assert!(result.passed, "{}", result.output);
        let times = TestTimes::load(home.path(), &folder);
        assert_eq!(tests(&times, "src/lib.rs"), ["tests::adds"]);
        let lib = &times.binaries["src/lib.rs"].runs;
        assert!(lib.len() == 1 && lib[0].tests == 1 && !lib[0].whole && !lib[0].at_least);
        assert_eq!(times.runs.len(), 1);
        assert_eq!(times.runs[0].check, CHANGED);
        assert_eq!(times.runs[0].binaries, ["src/lib.rs"]);

        let suite = async || {
            let command = "cargo test --no-fail-fast";
            crate::evidence::run_check_in(Ok(&slots), "test", command, dir, limit, |_| {})
                .await
                .0
        };
        let failed = suite().await;
        assert_eq!(failed.exit_code, Some(101), "{}", failed.output);
        let times = TestTimes::load(home.path(), &folder);
        assert_eq!(
            tests(&times, "src/lib.rs"),
            ["other::tests::untouched_fails", "tests::adds"]
        );
        assert_eq!(tests(&times, "tests/api.rs"), ["old_api_works"]);
        assert_eq!(times.binaries["src/lib.rs"].runs.len(), 2);
        assert!(times.binaries["src/lib.rs"].runs[1].whole);
        assert_eq!(times.runs.len(), 2);
        assert_eq!(times.runs[1].check, "test");
        assert!(times.runs[1].failed && !times.runs[0].failed);
        assert_eq!(times.runs[1].binaries, ["src/lib.rs", "tests/api.rs"]);

        std::fs::write(dir.join("src/other.rs"), "").unwrap();
        std::fs::remove_file(dir.join("tests/api.rs")).unwrap();
        let result = changed_within(&slots, dir, &base, root.path(), limit, true).await;
        assert!(result.passed, "{}", result.output);
        let times = TestTimes::load(home.path(), &folder);
        assert_eq!(times.runs.len(), 3);
        assert_eq!(tests(&times, "tests/api.rs"), ["old_api_works"]);

        let passed = suite().await;
        assert!(passed.passed, "{}", passed.output);
        let times = TestTimes::load(home.path(), &folder);
        assert_eq!(tests(&times, "src/lib.rs"), ["tests::adds"]);
        assert!(!times.binaries.contains_key("tests/api.rs"));
    }

    /// Issue #4668: when a package of the selection doesn't build, the times of the other
    /// packages' tests are kept, but not as a run of the whole selection.
    #[tokio::test]
    async fn a_run_with_a_package_that_does_not_build_is_no_run_of_the_selection() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let home = tempfile::tempdir().unwrap();
        let slots = slots_in(home.path());
        let dir = repo.path();
        let base = package_at(dir);
        std::fs::write(dir.join("src/lib.rs"), LIB.replace("a + b\n", "b + a\n")).unwrap();
        std::fs::create_dir_all(dir.join("core/src")).unwrap();
        let manifest = "[package]\nname = \"core-part\"\nversion = \"0.1.0\"\n\
                        edition = \"2021\"\n\n[workspace]\n";
        std::fs::write(dir.join("core/Cargo.toml"), manifest).unwrap();
        let broken = "#[test]\nfn broken() {\n    let _: u32 = \"\";\n}\n";
        std::fs::write(dir.join("core/src/lib.rs"), broken).unwrap();

        let limit = crate::evidence::CHECK_TIMEOUT;
        let result = changed_within(&slots, dir, &base, root.path(), limit, true).await;
        assert!(!result.passed, "{}", result.output);
        assert!(
            result.output.contains("mismatched types"),
            "{}",
            result.output
        );
        let times = TestTimes::load(home.path(), &times_folder(dir).await);
        let binaries: Vec<&str> = times.binaries.keys().map(String::as_str).collect();
        assert_eq!(binaries, ["src/lib.rs"]);
        assert_eq!(times.runs, []);
    }

    /// An orphan file beside tests too slow for the worker: the check leaves those to CI, and
    /// still says that no target is known to hold the orphan's.
    #[tokio::test]
    async fn a_selection_left_to_ci_still_names_the_orphan_file_beside_it() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let home = tempfile::tempdir().unwrap();
        let slots = slots_in(home.path());
        let dir = repo.path();
        let base = package_at(dir);
        std::fs::write(dir.join("src/lib.rs"), LIB.replace("a + b\n", "b + a\n")).unwrap();
        std::fs::create_dir_all(dir.join("tests/parts")).unwrap();
        std::fs::write(dir.join("tests/parts/orphan.rs"), "#[test]\nfn lost() {}\n").unwrap();
        let slow = crate::check_history::testing::tests_took(&[(
            "src/lib.rs",
            "tests::adds",
            30 * MINUTE,
        )]);
        TestTimes::record(home.path(), &times_folder(dir).await, slow, |_| true).unwrap();

        let limit = crate::evidence::CHECK_TIMEOUT;
        let left = changed_within(&slots, dir, &base, root.path(), limit, true).await;
        assert!(left.passed, "{}", left.output);
        assert!(left.output.starts_with(LEFT_TO_CI), "{}", left.output);
        assert_eq!(
            unmapped_note(&left),
            Some(
                "Not run: the tests in `tests/parts/orphan.rs`, which no Cargo target is known \
                 to hold."
            )
        );
    }

    /// Issue #4668: a `changed` run its time limit stops still records the test that finished,
    /// and that its binary takes at least as long as it ran; where the pull request's CI runs
    /// the tests, the next run of the same ones is left to it when they ran over 10 minutes. A
    /// run that is cancelled records nothing.
    #[tokio::test]
    async fn a_changed_run_the_limit_stops_records_what_finished_and_a_cancelled_one_nothing() {
        let (repo, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let home = tempfile::tempdir().unwrap();
        let slots = slots_in(home.path());
        let dir = repo.path();
        let base = package_at(dir);
        let folder = times_folder(dir).await;
        let hangs = "mod tests {\n    #[test]\n    fn hangs() {\n        \
                     std::thread::sleep(std::time::Duration::from_secs(600));\n    }\n\n";
        std::fs::write(dir.join("src/lib.rs"), LIB.replace("mod tests {\n", hangs)).unwrap();

        let limit = Duration::from_secs(10);
        let result = changed_within(&slots, dir, &base, root.path(), limit, true).await;
        assert!(timed_out(&result), "{}", result.output);
        let times = TestTimes::load(home.path(), &folder);
        let lib = &times.binaries["src/lib.rs"];
        let names: Vec<&str> = lib.tests.keys().map(String::as_str).collect();
        assert_eq!(names, ["tests::adds"]);
        assert!(lib.runs[0].at_least && lib.runs[0].tests == 2);
        assert!((1..=10_000).contains(&lib.runs[0].millis), "{times:?}");
        assert!(times.runs[0].at_least);
        assert_eq!(times.runs[0].binaries, ["src/lib.rs"]);
        assert!(times.runs[0].millis >= lib.runs[0].millis, "{times:?}");
        assert_eq!(times.runs[0].longest.as_deref(), Some("src/lib.rs"));

        // The same tests again, had a longer limit stopped them: the one that finished was
        // quick, but they take over 10 minutes.
        let longer = CheckTime {
            millis: 30 * MINUTE,
            ..times.runs[0].clone()
        };
        let longer = TestRun {
            check: Some(longer),
            binaries: Vec::new(),
        };
        TestTimes::record(home.path(), &folder, longer, |_| true).unwrap();
        let times = TestTimes::load(home.path(), &folder);
        assert_eq!(times.runs.len(), 2);
        let left = changed_within(&slots, dir, &base, root.path(), limit, true).await;
        assert!(left.passed, "{}", left.output);
        assert!(
            left.output
                .starts_with("left to CI: changed selects 2 of 4 tests (the time limit stopped "),
            "{}",
            left.output
        );
        assert_eq!(TestTimes::load(home.path(), &folder), times);

        let long = crate::evidence::CHECK_TIMEOUT;
        let run = changed_within(&slots, dir, &base, root.path(), long, false);
        let cancelled = tokio::time::timeout(Duration::from_secs(5), run).await;
        assert!(cancelled.is_err());
        assert_eq!(TestTimes::load(home.path(), &folder), times);
    }
}
