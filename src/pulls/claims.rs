//! Conflicts in a repository's claims file that a pull request's conflict update resolves
//! without a model. When the pull request and its base branch both only added claims at the
//! end of `evidence/claims.json`, the merge keeps the base's file as it is and moves the
//! claims the pull request added to a claims file of their own in `evidence/claims/`,
//! renumbering any whose id is already in use. The claims gate still checks every id.
//!
//! And the claims gate a CI fix of the claims runs (#2246, [`check`]): scripts/evidence.py's
//! matching of the claims files with the tests CI ran, without running any test.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::process::Stdio;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::changed_tests::Target;
use crate::evidence::CheckResult;
use crate::profile::INHERITED_CREDENTIAL_VARS;
use crate::worktree::conflicts_named;

/// The claims file parallel changes conflict in when each adds to its end.
pub(crate) const CLAIMS_FILE: &str = "evidence/claims.json";
/// The folder of claims files of their own, one per change (`<issue>-<name>.json`).
pub(crate) const CLAIMS_DIR: &str = "evidence/claims";

/// The claims a conflict update moved out of [`CLAIMS_FILE`] (see [`move_added`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MovedClaims {
    /// The new claims file, relative to the repository.
    pub(crate) path: String,
    /// Its contents.
    pub(crate) text: String,
    /// The moved claims' ids, as the pull request had them.
    pub(crate) ids: Vec<String>,
    /// The ids already in use, each with the id its claim has now.
    pub(crate) renumbered: Vec<(String, String)>,
}

impl MovedClaims {
    /// What the update did, as Markdown for its comment.
    pub(crate) fn summary(&self, base: &str) -> String {
        let count = self.ids.len().max(1);
        let claims = if count == 1 { "claim" } else { "claims" };
        let mut text = format!(
            "Resolved {} without a model: kept {base}'s file and moved the {count} {claims} \
             this pull request added to {}.",
            conflicts_named(&[CLAIMS_FILE.to_owned()]),
            conflicts_named(std::slice::from_ref(&self.path)),
        );
        if !self.renumbered.is_empty() {
            let renamed: Vec<String> = self
                .renumbered
                .iter()
                .map(|(old, new)| {
                    format!(
                        "{} is now {}",
                        conflicts_named(std::slice::from_ref(old)),
                        conflicts_named(std::slice::from_ref(new))
                    )
                })
                .collect();
            text += &format!(" Ids {base} already used: {}.", renamed.join(", "));
        }
        text
    }
}

/// A claims document's `claims` list and the rest of it.
fn parse(text: &str) -> Option<(Map<String, Value>, Vec<Value>)> {
    let Value::Object(mut doc) = serde_json::from_str(text).ok()? else {
        return None;
    };
    let Value::Array(claims) = doc.remove("claims")? else {
        return None;
    };
    Some((doc, claims))
}

fn id_of(claim: &Value) -> Option<&str> {
    claim.get("id")?.as_str()
}

/// The ids of the claims in claims document `text`.
pub(crate) fn ids(text: &str) -> Vec<String> {
    parse(text).map_or_else(Vec::new, |(_, claims)| {
        claims.iter().filter_map(id_of).map(str::to_owned).collect()
    })
}

/// The first id like `id` that `taken` doesn't have: its trailing number counted up (`AC-12`
/// becomes `AC-13`), or `-2`, `-3`… added when it has none.
fn renumber(id: &str, taken: &HashSet<String>) -> String {
    let stem = id.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &id[stem.len()..];
    match digits.parse::<u64>() {
        Ok(number) if digits.len() < 19 => (number + 1..)
            .map(|n| format!("{stem}{n:0width$}", width = digits.len()))
            .find(|candidate| !taken.contains(candidate)),
        _ => (2..)
            .map(|n| format!("{id}-{n}"))
            .find(|candidate| !taken.contains(candidate)),
    }
    .expect("an unbounded range has a free id")
}

/// The claims pull request `head` added to [`CLAIMS_FILE`], moved to a claims file of their
/// own named `<stem>.json` in [`CLAIMS_DIR`], when both it and `base` only added claims to
/// the `ancestor` they share: the rest of each document is the same, and each side keeps
/// every claim of the ancestor unchanged. A moved claim whose id `base` or another claims
/// file (`taken`) already uses gets the next free one. `files` are the claims files already
/// in [`CLAIMS_DIR`]: the new file's name doesn't take one of theirs. `None` when a side did
/// more than add claims, or the pull request added none `base` lacks.
pub(crate) fn move_added(
    ancestor: &str,
    head: &str,
    base: &str,
    stem: &str,
    taken: &HashSet<String>,
    files: &HashSet<String>,
) -> Option<MovedClaims> {
    let (ancestor_rest, ancestor) = parse(ancestor)?;
    let (head_rest, head) = parse(head)?;
    let (base_rest, base) = parse(base)?;
    if head_rest != ancestor_rest || base_rest != ancestor_rest {
        return None;
    }
    if !ancestor
        .iter()
        .all(|claim| head.contains(claim) && base.contains(claim))
    {
        return None;
    }
    let mut added: Vec<Value> = head
        .into_iter()
        .filter(|claim| !ancestor.contains(claim) && !base.contains(claim))
        .collect();
    if added.is_empty() {
        return None;
    }
    let mut taken = taken.clone();
    taken.extend(base.iter().filter_map(id_of).map(str::to_owned));
    let mut ids = Vec::new();
    let mut renumbered = Vec::new();
    for claim in &mut added {
        let Some(id) = id_of(claim).map(str::to_owned) else {
            continue;
        };
        let new = if taken.contains(&id) {
            let new = renumber(&id, &taken);
            claim["id"] = json!(new);
            renumbered.push((id.clone(), new.clone()));
            new
        } else {
            id.clone()
        };
        taken.insert(new);
        ids.push(id);
    }
    let path = (1..)
        .map(|n| match n {
            1 => format!("{CLAIMS_DIR}/{stem}.json"),
            n => format!("{CLAIMS_DIR}/{stem}-{n}.json"),
        })
        .find(|path| !files.contains(path))
        .expect("an unbounded range has a free name");
    let mut text = serde_json::to_string_pretty(&json!({ "claims": added })).ok()?;
    text.push('\n');
    Some(MovedClaims {
        path,
        text,
        ids,
        renumbered,
    })
}

/// The `<issue>-<name>` a claims file of a change's own is named, from its commit `message`:
/// the issue of its first `Refs: owner/repo#N` trailer, else pull request `number`, and up to
/// four words of its subject.
pub(crate) fn file_stem(message: &str, number: u64) -> String {
    let issue = message
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Refs:"))
        .find_map(|r| r.trim().rsplit_once('#')?.1.parse::<u64>().ok())
        .unwrap_or(number);
    let subject = message.lines().next().unwrap_or_default().to_lowercase();
    let mut name = subject
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .join("-");
    name.truncate(40);
    let name = name.trim_end_matches('-');
    if name.is_empty() {
        format!("{issue}-claims")
    } else {
        format!("{issue}-{name}")
    }
}

/// The check a CI fix of the claims runs (#2246): the claims gate on the claims files, against
/// the tests CI ran, without running any test (see [`check`]).
pub(crate) const CLAIMS_GATE: &str = "claims gate";

/// Characters of the claims gate's report its check keeps: its end.
const GATE_KEPT: usize = 8_000;

/// At most this many problems of a kind are listed, then how many more.
const LISTED: usize = 30;

/// The tests one of CI's runs of the claims gate (scripts/evidence.py) ran, each by the gate's
/// id (`lib::chats::a_search`, `agents::a_step_runs`) with how it went (`ok`, `FAILED` or
/// `ignored`), and whether CI ran them on Windows: there a claim's test for `unix` doesn't
/// apply and one for another OS does; elsewhere only one for `unix` does.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CiTests {
    pub(crate) windows: bool,
    pub(crate) tests: BTreeMap<String, String>,
}

/// Something the claims gate finds wrong, which fails it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Problem {
    /// Claim `number` of claims file `file` has no id.
    NoId { file: String, number: usize },
    /// More than one claim has this id.
    SharedId { id: String },
    /// Claim `claim` cites test `test`, which a run of CI (on Windows, or not) didn't pass: its
    /// `status` is `missing` (the run has no test of that id), `ignored` or `failed`.
    Test {
        claim: String,
        test: String,
        status: String,
        windows: bool,
    },
    /// Claim `claim` cites no test and no live check.
    NoEvidence { claim: String },
    /// Test `test`, which a run of CI ran or the change adds, is in no claim.
    Orphan { test: String, windows: bool },
}

/// The tests of CI's `runs` with the same test function as `test` (its path's last part), which
/// isn't one of them: the ids the gate knows that function by, such as `lib::chats::a_search`
/// for `lib::chats::tests::a_search`. At most 5.
pub(crate) fn same_function(runs: &[CiTests], test: &str) -> Vec<String> {
    let function = test.rsplit("::").next().unwrap_or(test);
    let mut same: Vec<String> = runs
        .iter()
        .flat_map(|run| run.tests.keys())
        .filter(|id| id.as_str() != test && id.rsplit("::").next() == Some(function))
        .cloned()
        .collect();
    same.sort();
    same.dedup();
    same.truncate(5);
    same
}

/// `problems` in words, a line or a list for each kind: the unproven claims, the test ids the
/// gate couldn't match in the tests CI ran (each with the ids CI's `runs` know its test function
/// by, see [`same_function`]), the tests that didn't pass in CI, the claims that cite nothing,
/// the tests no claim names, the claim ids more than one claim has, and the claims without one.
pub(crate) fn listed(problems: &BTreeSet<Problem>, runs: &[CiTests]) -> String {
    let code = |text: &str| conflicts_named(&[text.to_owned()]);
    let on = |windows: bool| if windows { " (on Windows)" } else { "" };
    let (mut unproven, mut unmatched, mut unpassed) = (Vec::new(), Vec::new(), Vec::new());
    let (mut bare, mut orphans, mut shared, mut no_id) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for problem in problems {
        match problem {
            Problem::Test {
                claim,
                test,
                status,
                windows,
            } => {
                if !unproven.contains(&code(claim)) {
                    unproven.push(code(claim));
                }
                let cited = format!("{}, cited by {}{}", code(test), code(claim), on(*windows));
                let same = same_function(runs, test);
                if status != "missing" {
                    unpassed.push(format!("{cited}: {status} in CI"));
                } else if same.is_empty() {
                    unmatched.push(cited);
                } else {
                    let same = conflicts_named(&same);
                    unmatched.push(format!("{cited}: CI ran the same test function as {same}"));
                }
            }
            Problem::NoEvidence { claim } => {
                if !unproven.contains(&code(claim)) {
                    unproven.push(code(claim));
                }
                bare.push(code(claim));
            }
            Problem::Orphan { test, windows } => {
                orphans.push(format!("{}{}", code(test), on(*windows)))
            }
            Problem::SharedId { id } => shared.push(code(id)),
            Problem::NoId { file, number } => {
                no_id.push(format!("claim {number} of {}", code(file)))
            }
        }
    }
    let mut text = String::new();
    write_items(&mut text, "Unproven claims", &unproven, false);
    let couldnt = "Test ids the claims gate couldn't match in the tests CI ran";
    write_items(&mut text, couldnt, &unmatched, true);
    write_items(&mut text, "Tests that didn't pass in CI", &unpassed, true);
    let cite_nothing = "Claims that cite no test and no live check";
    write_items(&mut text, cite_nothing, &bare, false);
    write_items(&mut text, "Tests no claim names", &orphans, false);
    write_items(&mut text, "Duplicate claim ids", &shared, false);
    write_items(&mut text, "Claims without an id", &no_id, false);
    text
}

/// Writes `items` to `text` after `title`: on one line, or as a list (`list`), the first
/// [`LISTED`] of them, then how many more. Nothing without items.
fn write_items(text: &mut String, title: &str, items: &[String], list: bool) {
    if items.is_empty() {
        return;
    }
    let shown = &items[..items.len().min(LISTED)];
    let more = items.len() - shown.len();
    if list {
        writeln!(text, "{title}:").expect("writing to a String");
        for item in shown {
            writeln!(text, "- {item}").expect("writing to a String");
        }
        if more > 0 {
            writeln!(text, "- and {more} more").expect("writing to a String");
        }
    } else {
        let mut named = shown.join(", ");
        if more > 0 {
            named += &format!(", and {more} more");
        }
        writeln!(text, "{title}: {named}").expect("writing to a String");
    }
}

/// A claims file as the gate reads it: its path in the folder, and its text or why it can't be
/// read.
type ClaimsFile = (String, Result<String, String>);

/// The claims files of the folder `dir`, as scripts/evidence.py finds them: its
/// [`CLAIMS_FILE`] when the folder has it or has no [`CLAIMS_DIR`], then each `.json` file in
/// [`CLAIMS_DIR`], by name.
async fn files_in(dir: &Path) -> Vec<ClaimsFile> {
    let is = |path: std::path::PathBuf, dir: bool| async move {
        tokio::fs::metadata(path)
            .await
            .is_ok_and(|meta| if dir { meta.is_dir() } else { meta.is_file() })
    };
    let folder = dir.join(CLAIMS_DIR);
    let has_dir = is(folder.clone(), true).await;
    let mut paths = Vec::new();
    if !has_dir || is(dir.join(CLAIMS_FILE), false).await {
        paths.push(CLAIMS_FILE.to_owned());
    }
    if has_dir && let Ok(mut entries) = tokio::fs::read_dir(&folder).await {
        let mut names = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".json") && is(entry.path(), false).await {
                names.push(name);
            }
        }
        names.sort();
        paths.extend(names.into_iter().map(|name| format!("{CLAIMS_DIR}/{name}")));
    }
    let mut files = Vec::new();
    for path in paths {
        let text = tokio::fs::read_to_string(dir.join(&path))
            .await
            .map_err(|error| error.to_string());
        files.push((path, text));
    }
    files
}

/// The claims files at `commit` of the repository whose worktree is the folder `dir`, as
/// [`files_in`] finds them in a folder.
async fn files_at(dir: &Path, commit: &str) -> Result<Vec<ClaimsFile>> {
    let listed = git(
        dir,
        &[
            "ls-tree",
            "-r",
            "-z",
            "--name-only",
            commit,
            "--",
            "evidence",
        ],
    )
    .await?;
    let paths: Vec<&str> = listed.split('\0').filter(|path| !path.is_empty()).collect();
    let in_folder = format!("{CLAIMS_DIR}/");
    let mut wanted = Vec::new();
    if paths.contains(&CLAIMS_FILE) || !paths.iter().any(|path| path.starts_with(&in_folder)) {
        wanted.push(CLAIMS_FILE.to_owned());
    }
    let mut named: Vec<String> = paths
        .iter()
        .filter(|path| {
            path.strip_prefix(&in_folder)
                .is_some_and(|name| !name.contains('/') && name.ends_with(".json"))
        })
        .map(|path| (*path).to_owned())
        .collect();
    named.sort();
    wanted.extend(named);
    let mut files = Vec::new();
    for path in wanted {
        let text = git(dir, &["show", &format!("{commit}:{path}")])
            .await
            .map_err(|error| format!("{error:#}"));
        files.push((path, text));
    }
    Ok(files)
}

/// Runs git with `args` in `dir`, without the credentials Proofkin's process may have: what it
/// printed.
async fn git(dir: &Path, args: &[&str]) -> Result<String> {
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
    ensure!(
        out.status.success(),
        "git {} failed: {}",
        args.first().copied().unwrap_or_default(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What the claims gate finds (see [`find`]): how many claims it read, or why it couldn't read
/// them, and its problems.
struct Found {
    claims: Result<usize, String>,
    problems: BTreeSet<Problem>,
}

/// What the claims gate finds in claims `files`, matched against the tests of CI's `runs` as
/// scripts/evidence.py matches them, with the tests a change `added` (by the gate's ids) as
/// passed, which check `changed` runs. Claim id problems stop it, as they stop the gate.
fn find(files: &[ClaimsFile], runs: &[CiTests], added: &[String]) -> Found {
    let unreadable = |why: String| Found {
        claims: Err(why),
        problems: BTreeSet::new(),
    };
    let mut docs = Vec::new();
    for (path, text) in files {
        let doc: Value = match text.as_ref().map(|text| serde_json::from_str(text)) {
            Ok(Ok(doc)) => doc,
            Ok(Err(error)) => return unreadable(format!("{path}: {error}")),
            Err(why) => return unreadable(format!("{path}: {why}")),
        };
        if !doc.get("claims").is_some_and(Value::is_array) {
            return unreadable(format!("{path} has no \"claims\" list"));
        }
        docs.push((path.as_str(), doc));
    }
    let claims: Vec<(&str, usize, &Value)> = docs
        .iter()
        .flat_map(|(path, doc)| {
            let listed = doc["claims"].as_array().into_iter().flatten();
            listed.enumerate().map(|(at, claim)| (*path, at + 1, claim))
        })
        .collect();
    let mut problems = id_problems(&claims);
    if problems.is_empty() {
        for run in runs {
            problems.extend(run_problems(&claims, run, added));
        }
    }
    Found {
        claims: Ok(claims.len()),
        problems,
    }
}

/// Each claim without an id, and each id more than one claim has, as scripts/evidence.py finds
/// them: an id is text that isn't blank.
fn id_problems(claims: &[(&str, usize, &Value)]) -> BTreeSet<Problem> {
    let mut problems = BTreeSet::new();
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for (file, number, claim) in claims {
        let id = claim.get("id").and_then(Value::as_str);
        match id.filter(|id| !id.trim().is_empty()) {
            Some(id) => *seen.entry(id).or_default() += 1,
            None => {
                problems.insert(Problem::NoId {
                    file: (*file).to_owned(),
                    number: *number,
                });
            }
        }
    }
    let shared = seen.into_iter().filter(|(_, count)| *count > 1);
    problems.extend(shared.map(|(id, _)| Problem::SharedId { id: id.to_owned() }));
    problems
}

/// Whether a claim's `evidence` applies to a run on Windows (`windows`) or elsewhere, as
/// scripts/evidence.py tells: evidence for no OS applies everywhere, for `unix` only off
/// Windows, and for another OS only on Windows.
fn applies(evidence: &Value, windows: bool) -> bool {
    match evidence.get("os") {
        None | Some(Value::Null) => true,
        Some(os) => (os.as_str() == Some("unix")) != windows,
    }
}

/// The problems the claims gate finds matching `claims` with the tests of CI's `run`, as
/// scripts/evidence.py does, the tests a change `added` counted as passed: each claim's test the
/// run didn't pass, each claim that cites no test and no live check, and each test of the run,
/// or the change added, that no claim names (doctests aside). Live checks count as not run, as
/// CI runs none.
fn run_problems(
    claims: &[(&str, usize, &Value)],
    run: &CiTests,
    added: &[String],
) -> BTreeSet<Problem> {
    let mut problems = BTreeSet::new();
    let (mut used, mut cited) = (HashSet::new(), HashSet::new());
    for (_, _, claim) in claims {
        let id = claim["id"].as_str().unwrap_or_default();
        let empty = |field: &str| claim[field].as_array().is_none_or(Vec::is_empty);
        if empty("tests") && empty("live") {
            problems.insert(Problem::NoEvidence {
                claim: id.to_owned(),
            });
        }
        for evidence in claim["tests"].as_array().into_iter().flatten() {
            let Some(test) = evidence.as_str().or_else(|| evidence["test"].as_str()) else {
                continue;
            };
            cited.insert(test);
            if !applies(evidence, run.windows) {
                continue;
            }
            used.insert(test);
            let status = if added.iter().any(|added| added == test) {
                "ok"
            } else {
                run.tests.get(test).map_or("missing", String::as_str)
            };
            let status = match status {
                "ok" => continue,
                "FAILED" => "failed",
                other => other,
            };
            problems.insert(Problem::Test {
                claim: id.to_owned(),
                test: test.to_owned(),
                status: status.to_owned(),
                windows: run.windows,
            });
        }
    }
    let ran = run
        .tests
        .keys()
        .filter(|test| !used.contains(test.as_str()));
    let new = added
        .iter()
        .filter(|test| !cited.contains(test.as_str()) && !run.tests.contains_key(*test));
    for test in ran.chain(new).filter(|test| !test.starts_with("doc::")) {
        problems.insert(Problem::Orphan {
            test: test.clone(),
            windows: run.windows,
        });
    }
    problems
}

/// The tests the change in folder `dir` adds since commit `start`, by the gate's ids (see
/// [`gate_id`]): check `changed` runs them, and CI ran none of them.
async fn added_tests(dir: &Path, start: &str) -> Result<Vec<String>> {
    let changes = crate::changed_tests::changes(dir, start).await?;
    let selection = crate::changed_tests::select(dir, &changes);
    let mut added: Vec<String> = selection
        .tests
        .iter()
        .filter(|test| test.added && test.unit.package.is_empty())
        .map(|test| gate_id(&test.unit.target, &test.name))
        .collect();
    added.sort();
    added.dedup();
    Ok(added)
}

/// A test's id as the claims gate names it: its target (`lib`, `bin`, or the integration test
/// target's name), then its path as the test harness prints it, without its `tests` module:
/// `lib::chats::a_search` for the library's `chats::tests::a_search`.
fn gate_id(target: &Target, name: &str) -> String {
    let target = match target {
        Target::Lib => "lib",
        Target::Bins => "bin",
        Target::Test(name) => name.as_str(),
    };
    let name = name.replace("::tests::", "::");
    let name = name.strip_prefix("tests::").unwrap_or(&name);
    format!("{target}::{name}")
}

/// What the claims gate of a CI fix of the claims judges the claims files against (see
/// [`check`]): the tests of each of CI's runs of the gate (none when CI's gate stopped at the
/// claims' ids, before it ran any test), and the problems it leaves to the pull request's CI,
/// which were there before the fix and aren't among those CI reported, as when the pull
/// request's base changed since CI ran (claim id problems aside, see [`Against::from_start`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Against {
    pub(crate) runs: Vec<CiTests>,
    #[serde(default)]
    pub(crate) left: BTreeSet<Problem>,
}

impl Against {
    /// What a fix of the problems CI `reported`, with the tests of CI's `runs`, made from commit
    /// `start` of the repository whose worktree is the folder `dir`, is judged against: the
    /// problems the gate finds at `start` that CI didn't report are left to CI, as CI's tests
    /// may be older than `start`. A claim id problem isn't: it is in the claims files alone,
    /// and it stops the gate, which would then match no claim with CI's tests. None are left
    /// when the claims files there can't be read.
    pub(crate) async fn from_start(
        dir: &Path,
        start: &str,
        runs: Vec<CiTests>,
        reported: &BTreeSet<Problem>,
    ) -> Self {
        let left = match files_at(dir, start).await {
            Ok(files) => find(&files, &runs, &[])
                .problems
                .difference(reported)
                .filter(|problem| {
                    !matches!(problem, Problem::NoId { .. } | Problem::SharedId { .. })
                })
                .cloned()
                .collect(),
            Err(_) => BTreeSet::new(),
        };
        Self { runs, left }
    }
}

/// The claims gate of a CI fix of the claims (#2246), as a check: scripts/evidence.py's matching
/// of the claims files of folder `dir` with the tests of CI's runs (`against`) and those the
/// fix adds since commit `start`, which check `changed` runs. It runs no test. It fails when it
/// can't read the claims, and on each problem it finds but those `against` leaves to CI, which
/// it names.
pub(crate) async fn check(dir: &Path, against: &Against, start: Option<&str>) -> CheckResult {
    let started = std::time::Instant::now();
    let mut notes = Vec::new();
    let added = match start {
        Some(start) => added_tests(dir, start).await.unwrap_or_else(|error| {
            notes.push(format!(
                "Couldn't tell which tests the change adds: {error:#}"
            ));
            Vec::new()
        }),
        None => Vec::new(),
    };
    let found = find(&files_in(dir).await, &against.runs, &added);
    let (passed, report) = verdict(&found, against, &added, &notes);
    CheckResult {
        name: CLAIMS_GATE.to_owned(),
        command: format!("built-in {CLAIMS_GATE}: the claims files against the tests CI ran"),
        exit_code: Some(i32::from(!passed)),
        passed,
        fails_without_change: false,
        timed_out_to_ci: false,
        toolchain: crate::toolchain::Versions::probe(dir, "", &[]).await,
        millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        output: crate::evidence::tail(&crate::redact::redact(&report).0, GATE_KEPT),
        cost: None,
    }
}

/// Whether the claims gate passes with what it `found` against `against`, and its report,
/// naming the tests the change `added` and `notes` (see [`check`]).
fn verdict(found: &Found, against: &Against, added: &[String], notes: &[String]) -> (bool, String) {
    let count = match &found.claims {
        Ok(count) => *count,
        Err(why) => return (false, format!("FAIL: can't read the claims: {why}\n")),
    };
    let matched = match against.runs.as_slice() {
        [] => "only their ids: CI's gate stopped at them, before it ran any test".to_owned(),
        [run] => {
            let on = if run.windows { " on Windows" } else { "" };
            format!("against the {} tests CI ran{on}", run.tests.len())
        }
        runs => format!("against the tests of each of CI's {} runs", runs.len()),
    };
    let mut text = format!(
        "The claims gate on the {count} claims of the claims files, {matched}, without running \
         any test.\n"
    );
    if !added.is_empty() {
        let added = conflicts_named(added);
        writeln!(
            text,
            "Tests this change adds, which check `changed` runs: {added}"
        )
        .expect("writing to a String");
    }
    let failing: BTreeSet<Problem> = found.problems.difference(&against.left).cloned().collect();
    let left: BTreeSet<Problem> = found
        .problems
        .intersection(&against.left)
        .cloned()
        .collect();
    text += &listed(&failing, &against.runs);
    if !left.is_empty() {
        text += "Left to the pull request's CI, as they were there before this change and CI \
                 didn't report them (as when the base changed since CI ran):\n";
        text += &listed(&left, &against.runs);
    }
    for note in notes {
        writeln!(text, "{note}").expect("writing to a String");
    }
    let passed = failing.is_empty();
    if !passed {
        let n = failing.len();
        let problems = if n == 1 { "problem" } else { "problems" };
        writeln!(text, "FAIL: {n} {problems} to fix in the claims files.")
            .expect("writing to a String");
    } else if !left.is_empty() {
        text += "PASS: nothing to fix in the claims files but what it leaves to CI.\n";
    } else if against.runs.is_empty() {
        text += "PASS: every claim has an id of its own.\n";
    } else {
        text += "PASS: every claim is proven, and every test is in a claim.\n";
    }
    (passed, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(claims: &[(&str, &str)]) -> String {
        let claims: Vec<Value> = claims
            .iter()
            .map(|(id, claim)| json!({"id": id, "claim": claim, "tests": []}))
            .collect();
        serde_json::to_string_pretty(&json!({ "claims": claims })).unwrap()
    }

    #[test]
    fn a_claims_conflict_where_a_side_changed_a_claim_is_left_to_the_model() {
        let ancestor = doc(&[("AC-1", "first")]);
        let head = doc(&[("AC-1", "first, extended"), ("AC-2", "pull request")]);
        let base = doc(&[("AC-1", "first"), ("AC-2", "main")]);
        let none = HashSet::new();
        assert_eq!(
            move_added(&ancestor, &head, &base, "7-x", &none, &none),
            None
        );

        let head = doc(&[("AC-1", "first"), ("AC-2", "pull request")]);
        let moved = move_added(&ancestor, &head, &base, "7-x", &none, &none).unwrap();
        assert_eq!(moved.renumbered, [("AC-2".to_owned(), "AC-3".to_owned())]);
        let files = HashSet::from([moved.path.clone()]);
        let taken = HashSet::from(["AC-3".to_owned()]);
        let again = move_added(&ancestor, &head, &base, "7-x", &taken, &files).unwrap();
        assert_eq!(again.path, "evidence/claims/7-x-2.json");
        assert_eq!(again.renumbered, [("AC-2".to_owned(), "AC-4".to_owned())]);
        assert_eq!(
            file_stem("Doctor: check Rust's toolchain\n\nRefs: acme/app#989\n", 7),
            "989-doctor-check-rust-s"
        );
    }

    /// Runs git with `args` in `dir`: what it printed.
    fn git_in(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args:?}: {said}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// Writes `text` at `path` in `dir`, with the folders it needs.
    fn write(dir: &Path, path: &str, text: &str) {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Issue #2246: the claims gate of a CI fix of the claims matches the claims files with the
    /// tests CI ran, as scripts/evidence.py does on CI's OS, without running any test. Before
    /// the fix it finds the problem CI reported, naming the id CI ran the test function by, and
    /// leaves to CI a problem that was there where the fix started and that CI didn't report (a
    /// claim the base added since CI ran); once the claim cites that id, it passes. A test the
    /// fix adds counts as passed, for check `changed` to run, once a claim names it. A claim's
    /// Windows test applies to a run on Windows only. A duplicate id stops the matching, and one
    /// that was there where the fix started isn't left to CI.
    #[tokio::test]
    async fn the_claims_gate_matches_the_claims_with_the_tests_ci_ran_without_running_any() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let (known, unmatched) = ("lib::chats::a_search", "lib::chats::tests::a_search");
        let words = "lib::chats::index::finds_words";
        let index = |tests: &[&str]| {
            let claim = json!({"id": "CHAT-INDEX-5", "claim": "Index.", "tests": tests});
            json!({ "claims": [claim] }).to_string()
        };
        let windows_test = json!({"test": "upgrade::a_windows_binary", "os": "windows"});
        let claims = json!({"claims": [
            {"id": "CHAT-1", "claim": "Search.", "tests": [known]},
            {"id": "UPG-1", "claim": "Upgrades.", "tests": [windows_test, "upgrade::checks_sums"]},
            {"id": "MAIN-1", "claim": "Merged since CI ran.", "tests": ["lib::fresh::from_main"]},
        ]});
        let chats = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn a_search() {}\n}\n";
        let manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
        write(dir, "Cargo.toml", manifest);
        write(dir, "src/lib.rs", "pub mod chats;\n");
        write(dir, "src/chats.rs", chats);
        write(dir, CLAIMS_FILE, &claims.to_string());
        let chat_index = "evidence/claims/2066-chat-index.json";
        write(dir, chat_index, &index(&[words, unmatched]));
        git_in(dir, &["init", "-q"]);
        git_in(dir, &["config", "core.autocrlf", "false"]);
        git_in(dir, &["add", "-A"]);
        let commit = ["-c", "user.name=t", "-c", "user.email=t@t"];
        let commit = [
            &commit[..],
            &["-c", "commit.gpgsign=false", "commit", "-qm", "s"],
        ]
        .concat();
        git_in(dir, &commit);
        let start = git_in(dir, &["rev-parse", "HEAD"]).trim().to_owned();

        let ran = |windows: bool| CiTests {
            windows,
            tests: [known, words, "upgrade::checks_sums"]
                .into_iter()
                .map(|test| (test.to_owned(), "ok".to_owned()))
                .collect(),
        };
        let missing = |claim: &str, test: &str, windows: bool| Problem::Test {
            claim: claim.into(),
            test: test.into(),
            status: "missing".into(),
            windows,
        };
        let reported = BTreeSet::from([missing("CHAT-INDEX-5", unmatched, false)]);
        let against = Against::from_start(dir, &start, vec![ran(false)], &reported).await;
        let drift = missing("MAIN-1", "lib::fresh::from_main", false);
        assert_eq!(against.left, BTreeSet::from([drift]));

        let before = check(dir, &against, Some(&start)).await;
        assert!(!before.passed, "{}", before.output);
        assert_eq!(before.name, CLAIMS_GATE);
        for expected in [
            "The claims gate on the 4 claims of the claims files, against the 3 tests CI ran, \
             without running any test.\n",
            &format!(
                "- `{unmatched}`, cited by `CHAT-INDEX-5`: CI ran the same test function as \
                 `{known}`\n"
            ),
            "\nLeft to the pull request's CI, as they were there before this change and CI \
             didn't report them (as when the base changed since CI ran):\nUnproven claims: \
             `MAIN-1`\n",
            "FAIL: 1 problem to fix in the claims files.\n",
        ] {
            assert!(before.output.contains(expected), "{}", before.output);
        }

        write(dir, chat_index, &index(&[words, known]));
        let fixed = check(dir, &against, Some(&start)).await;
        assert!(fixed.passed, "{}", fixed.output);
        assert!(
            fixed
                .output
                .ends_with("PASS: nothing to fix in the claims files but what it leaves to CI.\n"),
            "{}",
            fixed.output
        );

        let added = "fn a_search() {}\n\n    #[test]\n    fn finds_archived() {}";
        write(
            dir,
            "src/chats.rs",
            &chats.replace("fn a_search() {}", added),
        );
        let unnamed = check(dir, &against, Some(&start)).await;
        assert!(!unnamed.passed, "{}", unnamed.output);
        for expected in [
            "Tests this change adds, which check `changed` runs: `lib::chats::finds_archived`\n",
            "Tests no claim names: `lib::chats::finds_archived`\n",
        ] {
            assert!(unnamed.output.contains(expected), "{}", unnamed.output);
        }
        write(
            dir,
            chat_index,
            &index(&[words, known, "lib::chats::finds_archived"]),
        );
        let named = check(dir, &against, Some(&start)).await;
        assert!(named.passed, "{}", named.output);

        let on_windows = find(&files_in(dir).await, &[ran(true)], &[]);
        let windows_missing = missing("UPG-1", "upgrade::a_windows_binary", true);
        assert!(on_windows.problems.contains(&windows_missing));
        assert!(
            !find(&files_in(dir).await, &[ran(false)], &[])
                .problems
                .iter()
                .any(|problem| matches!(problem, Problem::Test { claim, .. } if claim == "UPG-1"))
        );

        let again = json!({"claims": [{"id": "CHAT-1", "claim": "Again.", "tests": [known]}]});
        write(dir, "evidence/claims/2067-again.json", &again.to_string());
        let shared = find(&files_in(dir).await, &[ran(false)], &[]);
        let id = "CHAT-1".to_owned();
        assert_eq!(shared.problems, BTreeSet::from([Problem::SharedId { id }]));

        // As when the base gained a claim with one of the pull request's ids since CI ran: the
        // duplicate would stop the gate before it matched CI's tests, so it isn't left to CI.
        git_in(dir, &["add", "-A"]);
        git_in(dir, &commit);
        let merged = git_in(dir, &["rev-parse", "HEAD"]).trim().to_owned();
        let against = Against::from_start(dir, &merged, vec![ran(false)], &reported).await;
        assert!(against.left.is_empty(), "{:?}", against.left);
        let duplicate = check(dir, &against, Some(&merged)).await;
        assert!(!duplicate.passed, "{}", duplicate.output);
        assert!(
            duplicate.output.contains("Duplicate claim ids: `CHAT-1`\n"),
            "{}",
            duplicate.output
        );
    }
}
