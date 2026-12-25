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
//! (#2246, #2790): one this worker's recorded time for the suite estimates at over
//! [`LEAVE_OVER`], or, with no recorded time, more than [`LEAVE_SHARE`] of the suite's tests.
//! None of its tests run then, and the check passes saying so (see [`choose`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::check_slots::CheckSlots;
use crate::evidence::{CheckOptions, CheckProgress, CheckResult};
use crate::profile::INHERITED_CREDENTIAL_VARS;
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
/// With no recorded time for the suite: the share of its tests (1 of 3) over which a
/// selection is left to the pull request's CI.
pub const LEAVE_SHARE: (usize, usize) = (1, 3);
/// How the line that says a selection was left to the pull request's CI starts, in the check's
/// output: `left to CI: changed selects N of M tests (…)`.
pub const LEFT_TO_CI: &str = "left to CI: changed selects ";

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

/// The pull request a step's work goes to, whose CI runs the folder's tests.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PullRequestCi {
    /// This worker's recorded time for the folder's whole test suite, in milliseconds.
    pub suite_millis: Option<u64>,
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
/// whether it leaves them to the pull request's CI. Only with `ci`, the pull request the step's
/// work goes to whose CI runs the folder's tests: when the suite's recorded time (scaled by the
/// share of the suite's tests selected) estimates them at over [`LEAVE_OVER`], or, with no
/// recorded time, when they are more than [`LEAVE_SHARE`] of the suite's tests. The suite is
/// every test function of the folder's Rust files a Cargo target holds.
pub fn choose(dir: &Path, changes: &[FileChange], ci: Option<&PullRequestCi>) -> Choice {
    let selection = select(dir, changes);
    let left_to_ci = ci
        .filter(|_| !selection.tests.is_empty())
        .and_then(|ci| too_many(selection.tests.len(), suite_size(dir), ci.suite_millis));
    Choice {
        selection,
        left_to_ci,
    }
}

/// Why `selected` of a suite of `suite` tests that takes `suite_millis` on this worker, if
/// known, are too many to run here (see [`choose`]); none if they aren't.
fn too_many(selected: usize, suite: usize, suite_millis: Option<u64>) -> Option<String> {
    let suite = suite.max(selected);
    let why = match suite_millis {
        Some(millis) => {
            let estimate = u128::from(millis) * selected as u128 / suite as u128;
            if estimate <= LEAVE_OVER.as_millis() {
                return None;
            }
            let estimate = u64::try_from(estimate).unwrap_or(u64::MAX);
            format!(
                "an estimated {} on this worker from its recorded {} for the suite, over {} min",
                crate::check_history::span(estimate),
                crate::check_history::span(millis),
                LEAVE_OVER.as_secs() / 60
            )
        }
        None => {
            let (part, of) = LEAVE_SHARE;
            if selected * of <= suite * part {
                return None;
            }
            format!(
                "more than {part} in {of} of the suite, with no recorded time for it on this \
                 worker"
            )
        }
    };
    Some(format!(
        "{LEFT_TO_CI}{selected} of {suite} tests ({why}); the pull request's CI runs the tests, \
         so none ran on this worker."
    ))
}

/// How many test functions the Rust files of the step's folder `dir` that a Cargo target
/// holds have, besides those in hidden folders, `target` and `node_modules`.
fn suite_size(dir: &Path) -> usize {
    let mut count = 0;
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
                    .and_then(|(package, rel)| target_of(&dir.join(package), &rel))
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
            let (target, prefix, integration) = target_of(&dir.join(&package), &rel)?;
            Some((Unit { package, target }, prefix, integration))
        });
        let Some((unit, prefix, integration)) = place else {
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
            let name = if prefix.is_empty() {
                path
            } else {
                format!("{prefix}::{path}")
            };
            selection.tests.push(Selected {
                unit: unit.clone(),
                name,
                added: was.is_none(),
            });
        }
    }
    selection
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

/// The target whose tests a package's file at `rel` holds, the module path of the file in it,
/// and whether it is an integration test's; none for a file of no target the check knows.
fn target_of(package: &Path, rel: &str) -> Option<(Target, String, bool)> {
    let parts: Vec<&str> = rel.split('/').collect();
    let unit = |target, rest: &[&str]| Some((target, module_path(rest), false));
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
        ["tests", file] => Some((
            Target::Test(file.strip_suffix(".rs")?.to_owned()),
            String::new(),
            true,
        )),
        ["tests", name, "main.rs"] => Some((Target::Test((*name).to_owned()), String::new(), true)),
        ["tests", name, rest @ ..]
            if package.join("tests").join(name).join("main.rs").is_file() =>
        {
            Some((Target::Test((*name).to_owned()), module_path(rest), true))
        }
        _ => None,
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

/// The `cargo test` commands that run `names` of `unit`, each short enough for any shell:
/// `--exact`, so a name runs only the test of that name.
fn commands(unit: &Unit, names: &[&str], locked: bool) -> Vec<String> {
    let mut head = "cargo test".to_owned();
    if locked {
        head += " --locked";
    }
    if !unit.package.is_empty() {
        head += &format!(" --manifest-path \"{}/Cargo.toml\"", unit.package);
    }
    head += &format!(" {} -- --exact", unit.target.args());
    let mut commands = Vec::new();
    let mut command = head.clone();
    for name in names {
        if command.len() + name.len() + 1 > MAX_COMMAND && command != head {
            commands.push(std::mem::replace(&mut command, head.clone()));
        }
        command += &format!(" {name}");
    }
    commands.push(command);
    commands
}

/// The commit a step started from, and where to check a failing test on it: the folder's
/// path in its checkout (empty: its root), its repository, and the folder its checkouts for
/// checks go in.
pub struct Start<'a> {
    pub commit: &'a str,
    pub prefix: &'a Path,
    pub repo: &'a Path,
    pub root: &'a Path,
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
    let timed_out = format!("check {CHANGED} timed out after ");
    if result
        .stop_reason()
        .is_some_and(|why| why.starts_with(&timed_out))
    {
        result.output = format!("{} {part}", result.output.trim());
    }
    result
}

pub(crate) const BUILDING: &str = "building the tests";
pub(crate) const RUNNING: &str = "running the tests";

/// Runs `tests` in `dir`, by unit, with the environment variables `env`. It first builds
/// their test binaries, each build for at most `build`, and moves the tests' deadline `until`
/// on by the time the builds took; the tests then run until `until`.
async fn run_tests(
    dir: &Path,
    tests: &[&Selected],
    env: &[(String, String)],
    build: Duration,
    until: &mut Instant,
    builds: &mut Builds,
    progress: &mut impl FnMut(CheckProgress),
) -> Ran {
    let locked = dir.join("Cargo.lock").is_file();
    let mut by_unit: BTreeMap<&Unit, Vec<&str>> = BTreeMap::new();
    for test in tests {
        by_unit.entry(&test.unit).or_default().push(&test.name);
    }
    let mut ran = Ran {
        outcomes: BTreeMap::new(),
        failed_runs: Vec::new(),
        unexplained: false,
        stopped: None,
    };
    let slots = CheckSlots::for_user();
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
                .build(
                    slots.as_ref(),
                    CHANGED,
                    dir,
                    env,
                    &command,
                    batch,
                    build,
                    progress,
                )
                .await;
            *until += began.elapsed();
            if result.stop_reason().is_some() {
                ran.stopped = Some(timed_out_while(result, BUILDING));
                return ran;
            }
            if !result.passed {
                ran.unexplained = true;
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
            let left = until.saturating_duration_since(Instant::now());
            // Its lines as they come, so a run that times out still says how the tests it
            // finished went: a test that failed before another hung fails the check (#3365).
            let (live, mut lines) = tokio::sync::mpsc::unbounded_channel();
            let options = crate::evidence::CheckOptions {
                env: env.to_vec(),
                live: Some(live),
                ..Default::default()
            };
            let (result, waited) = crate::evidence::run_check_options(
                slots.as_ref(),
                CHANGED,
                &command,
                dir,
                left.max(Duration::from_secs(1)),
                &options,
                &mut *progress,
            )
            .await;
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

/// Runs the `changed` check in the step's folder `dir`: the tests its change adds or edits
/// since the commit it started from (`start`), and the unit tests of the source files it
/// changes (see [`select`]), with the environment variables `env`. Its tests may take
/// `timeout`, not counting the build of their test binaries, which has a limit of `timeout`
/// of its own (#3365). A test that fails and was on that commit is run there too; one that
/// fails there as well doesn't fail the check, which names it. Passes, saying so, when there is
/// nothing to run, and when it leaves the tests to `ci`, the pull request's CI (see
/// [`choose`]).
pub(crate) async fn run(
    dir: &Path,
    start: Option<Start<'_>>,
    ci: Option<PullRequestCi>,
    timeout: Duration,
    env: &[(String, String)],
    progress: impl FnMut(CheckProgress),
) -> CheckResult {
    run_reporting(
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
pub(crate) async fn run_reporting(
    dir: &Path,
    start: Option<Start<'_>>,
    ci: Option<PullRequestCi>,
    timeout: Duration,
    env: &[(String, String)],
    builds: &mut Builds,
    mut progress: impl FnMut(CheckProgress),
) -> (CheckResult, Skipped) {
    let limits = Limits {
        build: timeout,
        tests: timeout,
    };
    let toolchain = Box::pin(crate::toolchain::Versions::probe(dir, "", env)).await;
    let (mut result, skipped) =
        run_limited(dir, start, ci, limits, env, builds, &mut progress).await;
    result.toolchain = toolchain;
    (result, skipped)
}

/// Runs the `changed` check as [`run_reporting`] does, within `limits`.
async fn run_limited(
    dir: &Path,
    start: Option<Start<'_>>,
    ci: Option<PullRequestCi>,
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
    // It reads the folder's Rust files to count its suite.
    let choice = {
        let dir = dir.to_path_buf();
        tokio::task::spawn_blocking(move || choose(&dir, &changes, ci.as_ref())).await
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
    let mut notes = Vec::new();
    if !selection.unmapped.is_empty() {
        notes.push(format!(
            "Not run: the tests in {}, which no Cargo target is known to hold.",
            named(&selection.unmapped)
        ));
    }
    if let Some(left) = left_to_ci {
        notes.insert(0, left);
        return (done(true, notes.join("\n")), Skipped::default());
    }
    let tests: Vec<&Selected> = selection.tests.iter().collect();
    let mut skipped = Skipped {
        selected: tests.len(),
        files: selection.unmapped.clone(),
        ..Skipped::default()
    };
    if tests.is_empty() {
        notes.insert(
            0,
            "Nothing to run: the change adds or edits no Rust test, and changes no source file \
             with unit tests."
                .to_owned(),
        );
        return (done(true, notes.join("\n")), skipped);
    }
    let mut ran = run_tests(
        dir,
        &tests,
        env,
        limits.build,
        &mut until,
        builds,
        &mut progress,
    )
    .await;
    if let Some(stopped) = ran.stopped.take() {
        return (stopped_after(stopped, &ran, &tests, notes), skipped);
    }
    let names: Vec<String> = tests.iter().map(|t| t.name.clone()).collect();
    let mut summary = vec![format!(
        "Ran the {} test{} the change adds or edits, or of the source files it changes: {}.",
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
        match on_start(
            dir,
            &start,
            &existing,
            env,
            limits.build,
            &mut until,
            builds,
            &mut progress,
        )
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
    let ran = run_tests(&base_dir, tests, &env, build, until, builds, progress).await;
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
        for file in ["Cargo.toml", "src/lib.rs", "tests/cli/main.rs"] {
            std::fs::write(dir.path().join(file), "").unwrap();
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
        assert_eq!(selection.unmapped, ["tests/common/mod.rs", "build.rs"]);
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

    /// A package at `dir` whose suite is 9 tests: the unit tests of `src/a.rs` and `src/b.rs`,
    /// 3 each, of `src/c.rs`, 1, and of `src/d.rs`, 2. Returns the change that edits the files
    /// `edited` of them, each without changing its tests.
    fn suite_of_nine(dir: &Path, edited: &[&str]) -> Vec<FileChange> {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "").unwrap();
        std::fs::write(dir.join("src/lib.rs"), "mod a;\nmod b;\nmod c;\nmod d;\n").unwrap();
        // Not the suite's: a file in the build folder.
        std::fs::write(dir.join("target/debug/x.rs"), "#[test]\nfn built() {}\n").unwrap();
        let units = |n: usize| {
            let tests: String = (0..n)
                .map(|i| format!("#[test]\nfn t{i}() {{}}\n"))
                .collect();
            format!("pub fn x() {{}}\n#[cfg(test)]\nmod tests {{\n{tests}}}\n")
        };
        for (file, n) in [("a", 3), ("b", 3), ("c", 1), ("d", 2)] {
            std::fs::write(dir.join(format!("src/{file}.rs")), units(n)).unwrap();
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

    /// Issue #2790: where the step's work goes to a pull request whose CI runs the tests, a
    /// selection this worker's recorded time for the suite estimates at over 10 minutes is left
    /// to that CI, even when it is a third of the suite or less; one estimated at 10 minutes or
    /// less runs, even when it is more than a third.
    #[test]
    fn a_changed_selection_estimated_over_ten_minutes_is_left_to_the_pull_requests_ci() {
        let dir = tempfile::tempdir().unwrap();
        // 3 of the 9 tests: a third.
        let change = suite_of_nine(dir.path(), &["a"]);
        let minutes = |m: u64| PullRequestCi {
            suite_millis: Some(m * 60_000),
        };
        // 3 of 9 tests of a 31-minute suite: an estimated 10 min 20 s.
        let left = choose(dir.path(), &change, Some(&minutes(31)));
        assert_eq!(left.selection.tests.len(), 3);
        let why = left.left_to_ci.expect("left to CI");
        assert!(
            why.starts_with("left to CI: changed selects 3 of 9 tests (an estimated "),
            "{why}"
        );
        assert!(why.contains("over 10 min"), "{why}");
        // A 30-minute suite: an estimated 10 minutes, which runs.
        let runs = choose(dir.path(), &change, Some(&minutes(30)));
        assert_eq!(runs.left_to_ci, None);
        assert_eq!(runs.selection, left.selection);
        // 6 of 9 tests of a 15-minute suite: more than a third, but an estimated 10 minutes.
        let change = suite_of_nine(dir.path(), &["a", "b"]);
        let runs = choose(dir.path(), &change, Some(&minutes(15)));
        assert_eq!((runs.selection.tests.len(), runs.left_to_ci), (6, None));
    }

    /// Issue #2790: with no recorded time for the suite, a selection of more than a third of
    /// the suite's tests is left to the pull request's CI; one of a third or less runs as
    /// before.
    #[test]
    fn with_no_timings_a_changed_selection_over_a_third_of_the_suite_is_left_to_ci() {
        let dir = tempfile::tempdir().unwrap();
        let unknown = PullRequestCi::default();
        let over = suite_of_nine(dir.path(), &["a", "c"]);
        let left = choose(dir.path(), &over, Some(&unknown));
        assert_eq!(
            left.left_to_ci.as_deref(),
            Some(
                "left to CI: changed selects 4 of 9 tests (more than 1 in 3 of the suite, with \
                 no recorded time for it on this worker); the pull request's CI runs the \
                 tests, so none ran on this worker."
            )
        );
        let third = suite_of_nine(dir.path(), &["a"]);
        let runs = choose(dir.path(), &third, Some(&unknown));
        assert_eq!(runs.left_to_ci, None);
        assert_eq!(runs.selection, select(dir.path(), &third));
        assert_eq!(runs.selection.tests.len(), 3);
    }

    /// Issue #2790: where the step's pull request CI doesn't run the folder's tests (or its
    /// work goes to none), check changed runs its selection however large or slow it is.
    #[test]
    fn a_folder_without_ci_tests_still_runs_its_whole_changed_selection() {
        let dir = tempfile::tempdir().unwrap();
        let everything = suite_of_nine(dir.path(), &["a", "b", "c", "d"]);
        let runs = choose(dir.path(), &everything, None);
        assert_eq!(runs.left_to_ci, None);
        assert_eq!(runs.selection.tests.len(), 9);
        assert_eq!(runs.selection, select(dir.path(), &everything));
    }

    /// A Git repository at `dir` whose package has a library with unit tests and an
    /// integration test file whose test always fails; its first commit.
    fn package_at(dir: &Path) -> String {
        let git = |args: &[&str]| {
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
        };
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
        };
        run(
            dir,
            Some(start),
            None,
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
            };
            let limits = Limits {
                build: Duration::from_secs(build),
                tests: Duration::from_secs(10),
            };
            run_limited(
                dir,
                Some(start),
                None,
                limits,
                &env,
                &mut Builds::default(),
                |_| {},
            )
            .await
        };

        let (mut hung, _) = changed(3).await;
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
        };
        let limits = Limits {
            build: crate::evidence::CHECK_TIMEOUT,
            tests: Duration::from_secs(10),
        };
        let (mut result, _) = run_limited(
            dir,
            Some(start),
            None,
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
}
