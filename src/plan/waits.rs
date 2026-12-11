//! Plans that wait for an issue or another plan (#1094), and the files a plan's steps name.
//!
//! A `wait:` line holds the whole plan: `wait: #N` (or `owner/repo#N`, in the plans' tracker
//! repository) until that issue is closed as completed (a pull request: merged), `wait: plan
//! N` until plan N has finished with its pull requests merged. While one isn't met, no step of
//! the plan starts (see [`super::Paused::waits`]); when one fails, or its issue is closed as
//! not planned, the plan waits for its owner and says why.
//!
//! Plans that change the same files make conflicting pull requests: when a plan is checked or
//! started, the files its steps change are compared with those of the running plans and the
//! open pull requests of its repository, and each overlap is shown as a warning with a fix
//! that adds the `wait:` line (see [`overlaps`]). A step's text says what it changes (paths
//! named as reading, after "Read first" or "Follow", don't count: see [`files_changed`]);
//! once a step has a commit or a pull request, what they change replaces that guess (#1171).
//! A wait for one of a running plan's open pull requests settles the files it changes, and an
//! overlap only through such pull requests offers to wait for them before the plan (#1582).
//! Plan conventions with `wait: overlapping` add those `wait:` lines themselves, but for an
//! overlap only in their shared docs, or with a plan that hasn't started (#1593: see
//! [`super::conventions::Linked::overlap_waits`]).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Edit, Fix, NamedIssue, Plan, Problem, StepState};
use crate::runs::RunRecord;
use crate::tracker::Api;

/// What a `wait:` line holds its plan for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum Wait {
    /// `wait: #N` or `wait: owner/repo#N`: until the issue is closed as completed, or the pull
    /// request merged.
    Issue(NamedIssue),
    /// `wait: plan N`: until plan N has finished and its pull requests merged.
    Plan(u64),
}

impl Wait {
    /// Reads what follows `wait:`.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        let word = text.split_whitespace().next().unwrap_or_default();
        if word.eq_ignore_ascii_case("plan") {
            let number = text[word.len()..].trim();
            return number
                .parse::<u64>()
                .ok()
                .filter(|n| *n > 0)
                .map(Self::Plan)
                .ok_or_else(|| {
                    anyhow!("wait: plan needs the plan's number, e.g. wait: plan 187, got {text:?}")
                });
        }
        NamedIssue::parse(text).map(Self::Issue).ok_or_else(|| {
            anyhow!(
                "wait: takes an issue (#N or owner/repo#N) or a plan (plan N) to wait for, \
                 got {text:?}"
            )
        })
    }

    /// Whether this waits for issue or pull request `number` of the plans' repository.
    fn is_issue(&self, number: u64) -> bool {
        matches!(self, Self::Issue(issue) if issue.number() == number)
    }
}

impl std::fmt::Display for Wait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Issue(issue) => write!(f, "{issue}"),
            Self::Plan(n) => write!(f, "plan {n}"),
        }
    }
}

impl From<Wait> for String {
    fn from(wait: Wait) -> Self {
        wait.to_string()
    }
}

impl TryFrom<String> for Wait {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        Self::parse(&text)
    }
}

/// Reads a `wait:` line's value into `waits`; the same wait twice is refused.
pub(crate) fn parse_line(rest: &str, waits: &mut Vec<Wait>) -> Result<()> {
    let wait = Wait::parse(rest)?;
    if waits.contains(&wait) {
        bail!("wait: {wait} is given twice");
    }
    waits.push(wait);
    Ok(())
}

/// A wait of a running plan as its card shows it: what it says, and whether it waits for its
/// owner (what it waits for failed or was closed as not planned).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitOn {
    pub wait: Wait,
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
    /// The files that make the plan wait, which it and what it waits for both change, where
    /// they were known as the wait was added (#2034): its text names them while it waits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

impl WaitOn {
    /// A wait not looked at yet.
    pub fn new(wait: Wait) -> Self {
        let text = format!("Waiting for {wait}");
        Self {
            wait,
            text,
            blocked: false,
            files: Vec::new(),
        }
    }
}

/// Where a wait is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Not yet: what the card says.
    Waiting(String),
    /// What it waits for failed, or was closed as not planned: the plan waits for its owner.
    Blocked(String),
    /// Done: the plan stops waiting for it.
    Met,
}

impl Status {
    /// While the plan waits, what it says naming `files`, those that make it wait (#2034):
    /// "Waiting for plan 7 (Parser) to finish and merge its pull requests: both change
    /// src/plan.rs".
    pub fn naming(self, files: &[String]) -> Self {
        match self {
            Self::Waiting(text) if !files.is_empty() => {
                Self::Waiting(format!("{text}: both change {}", files.join(", ")))
            }
            other => other,
        }
    }
}

/// Checks `wait:` lines: a bare `#N` needs the plans' tracker repository `repo`, a named
/// issue must be in it, and a plan must be known (`known_plan`). The problems, as errors.
pub fn check(waits: &[Wait], repo: Option<&str>, known_plan: impl Fn(u64) -> bool) -> Vec<String> {
    let mut errors = Vec::new();
    for wait in waits {
        match wait {
            Wait::Issue(NamedIssue::Local(n)) if repo.is_none() => errors.push(format!(
                "wait: #{n} needs the plans' tracker repository: add tracker: owner/repo, or \
                 link a tracker"
            )),
            Wait::Issue(NamedIssue::Qualified { repo: named, .. })
                if !repo.is_some_and(|repo| repo.eq_ignore_ascii_case(named)) =>
            {
                errors.push(format!(
                    "wait: {wait} is outside the plans' tracker repository ({}): a plan waits \
                     for issues of its tracker repository",
                    repo.unwrap_or("none")
                ));
            }
            Wait::Plan(n) if !known_plan(*n) => errors.push(format!(
                "wait: there is no plan {n}: name a plan that is running or ran here"
            )),
            _ => {}
        }
    }
    errors
}

/// The plans `waiting` waits for, by plan, as `wait: plan N` lines say: whether plan `from`
/// waits, directly or through others, for plan `to` (a wait the other way would never end).
pub fn waits_through(waiting: &BTreeMap<u64, Vec<u64>>, from: u64, to: u64) -> bool {
    let mut seen = HashSet::new();
    let mut next = vec![from];
    while let Some(plan) = next.pop() {
        if plan == to {
            return true;
        }
        if seen.insert(plan) {
            next.extend(waiting.get(&plan).into_iter().flatten().copied());
        }
    }
    false
}

/// What GitHub says of the issue or pull request a wait names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueSeen {
    pub title: String,
    pub pull_request: bool,
    pub open: bool,
    pub merged: bool,
    /// Why a closed issue was closed: `COMPLETED`, `NOT_PLANNED` or `DUPLICATE`.
    pub reason: Option<String>,
}

const ISSUE_QUERY: &str = "query WaitIssue($owner: String!, $name: String!, $number: Int!) { \
    repository(owner: $owner, name: $name) { issueOrPullRequest(number: $number) { \
    __typename ... on Issue { title state stateReason } \
    ... on PullRequest { title state merged } } } }";

/// Issue or pull request `number` of `repo`, or none when it has none.
pub async fn read_issue(api: &dyn Api, repo: &str, number: u64) -> Result<Option<IssueSeen>> {
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| anyhow!("{repo} isn't owner/repo"))?;
    let reply = api
        .graphql(
            ISSUE_QUERY,
            json!({ "owner": owner, "name": name, "number": number }),
        )
        .await?;
    let node = &reply.data["repository"]["issueOrPullRequest"];
    if node.is_null() {
        return match reply.errors.first() {
            Some(error) if error.kind.as_deref() != Some("NOT_FOUND") => {
                Err(anyhow!("{}", error.message))
            }
            _ => Ok(None),
        };
    }
    let text = |key: &str| node[key].as_str().unwrap_or_default().to_owned();
    Ok(Some(IssueSeen {
        title: text("title"),
        pull_request: node["__typename"] == "PullRequest",
        open: node["state"] == "OPEN",
        merged: node["merged"].as_bool().unwrap_or(false),
        reason: node["stateReason"].as_str().map(str::to_owned),
    }))
}

/// Where a wait for issue `issue` is, from what GitHub said of it (`seen`; an error when it
/// couldn't be asked) in the plans' repository `repo`.
pub fn issue_status(issue: &NamedIssue, repo: &str, seen: Result<Option<IssueSeen>>) -> Status {
    let seen = match seen {
        Ok(Some(seen)) => seen,
        Ok(None) => {
            return Status::Blocked(format!(
                "Waiting for you: there is no issue or pull request {issue} in {repo}"
            ));
        }
        Err(e) => {
            return Status::Waiting(format!(
                "Waiting for {issue} to merge (GitHub couldn't be asked: {e:#}; it is asked \
                 again in a minute)"
            ));
        }
    };
    let named = format!("{issue} ({})", seen.title);
    if seen.open {
        return Status::Waiting(format!("Waiting for {named} to merge"));
    }
    if seen.pull_request {
        return if seen.merged {
            Status::Met
        } else {
            Status::Blocked(format!(
                "Waiting for you: pull request {named} was closed without being merged"
            ))
        };
    }
    match seen.reason.as_deref() {
        Some("NOT_PLANNED") => Status::Blocked(format!(
            "Waiting for you: {named} was closed as not planned"
        )),
        Some("DUPLICATE") => Status::Blocked(format!(
            "Waiting for you: {named} was closed as a duplicate"
        )),
        _ => Status::Met,
    }
}

/// A plan running here, as waits and overlaps see it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Running {
    pub plan: u64,
    pub run: String,
    /// The run it resumes, if it resumes one.
    pub resumes: Option<String>,
    pub title: String,
    /// The repository it works in, and the files its steps change (see [`plan_files`]).
    pub repo: Option<String>,
    pub files: PlanFiles,
    /// Its open pull requests.
    pub pulls: Vec<u64>,
    /// The plans its `wait: plan N` lines wait for.
    pub waits_for: Vec<u64>,
    /// The issues it works on (#1399): the one its run is tracked on, those its steps name or
    /// are tracked on, each in its repository where known.
    pub issues: Vec<NamedIssue>,
}

/// The plans whose run has ended here and whose record isn't saved yet (#1763): a record is
/// saved once the run's tracking has finished on GitHub, which can take minutes. The boss
/// marks a plan here before it leaves the running plans, and drops the mark once its record
/// is saved: from its start on, a plan is running, ending or saved. Only `wait: plan N`
/// checks look here: [`known_plan`] knows these plans, and [`plan_status`] waits on them.
#[derive(Debug, Clone, Default)]
pub struct Ending(Arc<Mutex<BTreeMap<u64, Running>>>);

impl Ending {
    /// Marks `plan` (as it ran) as ending, until the mark returned is dropped.
    pub fn mark(&self, plan: Running) -> EndingMark {
        let n = plan.plan;
        self.lock().insert(n, plan);
        EndingMark {
            ending: self.clone(),
            plan: n,
        }
    }

    /// The plans ending now.
    pub fn now(&self) -> Vec<Running> {
        self.lock().values().cloned().collect()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<u64, Running>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A plan's mark as ending (see [`Ending::mark`]): dropping it drops the mark.
#[derive(Debug)]
#[must_use = "the plan is ending only while its mark is kept"]
pub struct EndingMark {
    ending: Ending,
    plan: u64,
}

impl Drop for EndingMark {
    fn drop(&mut self) {
        self.ending.lock().remove(&self.plan);
    }
}

/// A saved run as a wait reads it: only its id, plan and the run it resumes.
#[derive(Debug, Clone, Deserialize)]
struct Saved {
    id: String,
    #[serde(default)]
    plan: Option<u64>,
    #[serde(default)]
    resumes: Option<String>,
}

fn saved_runs(runs_dir: &Path) -> Vec<Saved> {
    let Ok(entries) = std::fs::read_dir(runs_dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let bytes = std::fs::read(entry.path().join("run.json")).ok()?;
            serde_json::from_slice(&bytes).ok()
        })
        .collect()
}

/// Whether plan `n` is running here (`running`, taken before), ending here (`ending`: its run
/// has ended and its record isn't saved yet) or ran here (its run is saved in `runs_dir`).
/// Looked at in the order a plan goes through them, so one that moves on meanwhile is seen.
pub fn known_plan(runs_dir: &Path, running: &[Running], ending: &Ending, n: u64) -> bool {
    running.iter().any(|r| r.plan == n)
        || ending.now().iter().any(|r| r.plan == n)
        || saved_runs(runs_dir).iter().any(|s| s.plan == Some(n))
}

/// Why a finished run doesn't count as done with its pull requests merged, if it doesn't.
pub fn run_problem(run: &RunRecord) -> Option<String> {
    if run.cancelled() {
        return Some("was cancelled".to_owned());
    }
    for s in &run.steps {
        let id = &s.step.id;
        match &s.state {
            StepState::Done { .. } if s.step.pr => {
                if let Some(outcome) = crate::runs::step_outcome(&s.state, true)
                    && outcome.contains("closed without being merged")
                {
                    return Some(format!("failed: its {outcome}"));
                }
            }
            StepState::Done { .. } => {}
            StepState::Failed { .. } => return Some(format!("failed: step {id} failed")),
            StepState::Skipped { .. } => return Some(format!("failed: step {id} was skipped")),
            _ => return Some(format!("ended before step {id} did")),
        }
    }
    None
}

/// The newest of `runs` (run ids sort by when they started).
fn newest<'a>(runs: impl Iterator<Item = &'a Saved>) -> Option<&'a Saved> {
    runs.max_by(|a, b| a.id.cmp(&b.id))
}

/// The plan running here that works on what `wait` waits for (#1399), if one does: for a
/// plan, that plan or the run that goes on with it (it was resumed, maybe again), as
/// [`plan_status`] follows it; for an issue, a plan working on it (see [`Running::issues`]).
/// `repo` is the plans' tracker repository, which a bare `#N` is in.
pub fn working_plan<'a>(
    runs_dir: &Path,
    running: &'a [Running],
    wait: &Wait,
    repo: Option<&str>,
) -> Option<&'a Running> {
    let n = match wait {
        Wait::Plan(n) => *n,
        Wait::Issue(issue) => {
            let (repo, number) = issue.identity(repo);
            return running.iter().find(|r| {
                r.issues.iter().any(|theirs| {
                    let (other, at) = theirs.identity(None);
                    at == number && (repo.is_none() || other.is_none() || other == repo)
                })
            });
        }
    };
    if let Some(r) = running.iter().find(|r| r.plan == n) {
        return Some(r);
    }
    let saved = saved_runs(runs_dir);
    let mut run = newest(saved.iter().filter(|s| s.plan == Some(n)))?;
    let mut seen = HashSet::new();
    loop {
        if let Some(r) = running
            .iter()
            .find(|r| r.resumes.as_deref() == Some(run.id.as_str()))
        {
            return Some(r);
        }
        run = newest(
            saved
                .iter()
                .filter(|s| s.resumes.as_deref() == Some(run.id.as_str())),
        )
        .filter(|by| seen.insert(by.id.clone()))?;
    }
}

/// Where a wait for plan `n` is: running here (or resumed by a plan running here), done with
/// its pull requests merged, or ended otherwise. A plan whose run has ended here but whose
/// record isn't saved yet (`ending`, #1763) is waited on as one running, until its record
/// says how it ended. `was_running` is its title when the wait saw it running before: a plan
/// that just ended is saved a moment later.
pub fn plan_status(
    runs_dir: &Path,
    running: &[Running],
    ending: &Ending,
    n: u64,
    was_running: Option<&str>,
) -> Status {
    let finish = "to finish and merge its pull requests";
    // Those ending are looked at after those running (`running` was taken before) and before
    // the saved runs, the order a plan goes through them: one that moves on meanwhile is seen.
    let ending = ending.now();
    let going = || running.iter().chain(&ending);
    if let Some(r) = going().find(|r| r.plan == n) {
        return Status::Waiting(format!("Waiting for plan {n} ({}) {finish}", r.title));
    }
    let saved = saved_runs(runs_dir);
    let Some(mut run) = newest(saved.iter().filter(|s| s.plan == Some(n))) else {
        return match was_running {
            Some(title) => Status::Waiting(format!("Waiting for plan {n} ({title}) {finish}")),
            None => Status::Blocked(format!("Waiting for you: there is no plan {n}")),
        };
    };
    // A run that was resumed goes on in the run that resumes it.
    let mut seen = HashSet::new();
    loop {
        if let Some(r) = going().find(|r| r.resumes.as_deref() == Some(run.id.as_str())) {
            return Status::Waiting(format!(
                "Waiting for plan {n}, resumed as plan {} ({}), {finish}",
                r.plan, r.title
            ));
        }
        let by = newest(
            saved
                .iter()
                .filter(|s| s.resumes.as_deref() == Some(run.id.as_str())),
        );
        match by {
            Some(by) if seen.insert(by.id.clone()) => run = by,
            _ => break,
        }
    }
    let record = match RunRecord::load(runs_dir, &run.id) {
        Ok(record) => record,
        Err(e) => {
            return Status::Blocked(format!(
                "Waiting for you: plan {n}'s run {} can't be read: {e:#}",
                run.id
            ));
        }
    };
    match run_problem(&record) {
        None => Status::Met,
        Some(why) => {
            let resumed = match record.plan {
                Some(plan) if plan != n => format!(", resumed as plan {plan}"),
                _ => String::new(),
            };
            Status::Blocked(format!(
                "Waiting for you: plan {n} ({}){resumed} {why}",
                record.title()
            ))
        }
    }
}

/// What a plan is about, in a line: its summary, else its first claim, else its first step.
pub fn plan_title(plan: &Plan) -> String {
    let text = plan
        .about
        .as_deref()
        .and_then(|about| about.lines().next())
        .or_else(|| plan.claims.first().map(|c| c.text.as_str()))
        .or_else(|| plan.steps.first().map(|s| s.prompt.as_str()))
        .unwrap_or_default();
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 80 {
        format!("{}…", line.chars().take(79).collect::<String>())
    } else {
        line
    }
}

/// File extensions a bare file name (without a folder) is taken as a file by.
const FILE_EXTENSIONS: &[&str] = &[
    "c", "cjs", "cpp", "cs", "css", "go", "h", "html", "java", "js", "json", "jsx", "lock", "md",
    "mjs", "ps1", "py", "rs", "sh", "toml", "ts", "tsx", "txt", "yaml", "yml",
];

/// The file paths `text` names, as written (`src/plan.rs`, `ui/app.js`, `README.md`): words
/// with a file extension, and a folder or a known extension. Links and addresses are not.
pub fn files_named(text: &str) -> BTreeSet<String> {
    let mut files = BTreeSet::new();
    for word in text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')')) {
        if word.contains("://") || word.contains('@') {
            continue;
        }
        let word = word.trim_matches(|c: char| {
            matches!(
                c,
                '`' | '"' | '\'' | '[' | ']' | '<' | '>' | '*' | '{' | '}'
            )
        });
        let word = word.trim_end_matches(['.', ':', '!', '?']);
        // A line number after it: src/plan.rs:42.
        let word = match word.rsplit_once(':') {
            Some((path, line)) if line.bytes().all(|b| b.is_ascii_digit()) => path,
            _ => word,
        };
        let path = word.replace('\\', "/");
        let path = path.trim_start_matches("./");
        let name = path.rsplit('/').next().unwrap_or_default();
        let Some((stem, extension)) = name.rsplit_once('.') else {
            continue;
        };
        let extension_like = !extension.is_empty()
            && extension.len() <= 8
            && extension.starts_with(|c: char| c.is_ascii_alphabetic())
            && extension.chars().all(|c| c.is_ascii_alphanumeric());
        let in_folder = path.contains('/') && !path.starts_with('/') && !path.contains("//");
        if stem.is_empty()
            || !extension_like
            || !(in_folder || FILE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
            || !path
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+'))
        {
            continue;
        }
        files.insert(path.to_owned());
    }
    files
}

/// Words that start naming files to read rather than change: `Read first: docs/x.md`,
/// `Follow docs/ux-guidelines.md`, `(see src/plan.rs)`.
const READ_WORDS: &[&str] = &["read", "reads", "follow", "follows", "see"];

/// Words that start naming files to change again after files to read.
const CHANGE_WORDS: &[&str] = &[
    "add", "change", "create", "delete", "document", "edit", "extend", "fix", "modify", "move",
    "remove", "rename", "replace", "update", "write",
];

/// `word` without the marks around it, in lower case.
fn bare_word(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// Whether `word` ends a sentence: a full stop (not an abbreviation such as `e.g.`), a
/// question or exclamation mark, or a semicolon.
fn ends_sentence(word: &str) -> bool {
    let word = word.trim_end_matches(['"', '\'', '`', ')', ']', '*']);
    if word.ends_with(['?', '!', ';']) {
        return true;
    }
    let Some(before) = word.strip_suffix('.') else {
        return false;
    };
    let abbreviation = before.contains('.') && !before.contains('/') && before.len() <= 4;
    !before.is_empty() && !abbreviation
}

/// Whether a line is an item of a list: `- `, `* `, `+ ` or `1.`.
fn list_item(line: &str) -> bool {
    let line = line.trim_start();
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    line.starts_with(['-', '*', '+']) || (digits > 0 && line[digits..].starts_with(['.', ')']))
}

/// The files `text` names as files to change (see [`files_named`]), without those it names
/// as reading (#1171): after "Read first", "Follow" or "see" (to the end of the sentence, of
/// the parenthesis it opens, or a word such as "change" or "update"), in the list under a
/// line such as "Read first:", and between "as" and "does" (`as src/x.rs does`).
pub fn files_changed(text: &str) -> BTreeSet<String> {
    let mut files = BTreeSet::new();
    let mut list_reads = false;
    for line in text.lines() {
        let item = list_item(line);
        let mut reading = list_reads && item;
        let (mut depth, mut read_depth) = (0usize, 0usize);
        let words: Vec<&str> = line.split_whitespace().collect();
        let mut start = 0;
        for (i, word) in words.iter().enumerate() {
            depth += word.matches('(').count();
            let bare = bare_word(word);
            if READ_WORDS.contains(&bare.as_str())
                || (bare == "following"
                    && words.get(i + 1).is_some_and(|w| !files_named(w).is_empty()))
            {
                if !reading {
                    reading = true;
                    read_depth = depth;
                }
            } else if CHANGE_WORDS.contains(&bare.as_str()) {
                reading = false;
            }
            if !reading {
                let sentence = &words[start..];
                let at = i - start;
                let as_before = sentence[at.saturating_sub(3)..at]
                    .iter()
                    .any(|w| bare_word(w) == "as");
                let does_after = sentence[at + 1..sentence.len().min(at + 4)]
                    .iter()
                    .any(|w| matches!(bare_word(w).as_str(), "does" | "do" | "did"));
                if !(as_before && does_after) {
                    files.extend(files_named(word));
                }
            }
            depth = depth.saturating_sub(word.matches(')').count());
            if reading && depth < read_depth {
                reading = false;
            }
            if ends_sentence(word) {
                reading = false;
                depth = 0;
                start = i + 1;
            }
        }
        // `Read first:` names the files to read in the list under it.
        list_reads = (reading && line.trim_end().ends_with(':')) || (list_reads && item);
    }
    files
}

/// The files a plan's steps change: for a step with a commit or a pull request, the files
/// they change, else the files its text names as changes (see [`files_changed`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanFiles {
    pub files: BTreeSet<String>,
    /// Those a commit or a pull request's diff changes, not guessed from a step's text.
    pub sure: BTreeSet<String>,
    /// Those the text of a step without a commit or a pull request names: a step may still
    /// change them, whatever its plan's pull requests change (#1582).
    pub named: BTreeSet<String>,
}

impl PlanFiles {
    /// Files guessed from steps' text.
    pub fn guessed<S: Into<String>>(files: impl IntoIterator<Item = S>) -> Self {
        let mut guessed = Self::default();
        guessed.add_named(files.into_iter().map(Into::into));
        guessed
    }

    /// Adds files a step's text names.
    fn add_named(&mut self, files: impl IntoIterator<Item = String>) {
        for file in files {
            self.files.insert(file.clone());
            self.named.insert(file);
        }
        self.fold_bare_names();
    }

    /// Adds files a commit or a pull request's diff changes.
    pub fn add_sure<'a>(&mut self, files: impl IntoIterator<Item = &'a String>) {
        for file in files {
            self.files.insert(file.clone());
            self.sure.insert(file.clone());
        }
        self.fold_bare_names();
    }

    /// Counts a bare file name a step's text names (`70-live.js`) once, as the path of the
    /// plan's it is the last part of (`ui/app/70-live.js`), as named (#2034). A file a commit
    /// or a diff changes is a path from the repository's top, `README.md` too, and stays.
    fn fold_bare_names(&mut self) {
        let bare: Vec<String> = self
            .named
            .iter()
            .filter(|file| !file.contains('/') && !self.sure.contains(*file))
            .cloned()
            .collect();
        for name in bare {
            let end = format!("/{name}");
            let paths: Vec<String> = self
                .files
                .iter()
                .filter(|file| file.ends_with(&end))
                .cloned()
                .collect();
            if paths.is_empty() {
                continue;
            }
            self.files.remove(&name);
            self.named.remove(&name);
            self.named.extend(paths);
        }
    }

    /// These files but those `left_out` says, such as the shared docs of plan conventions,
    /// which hold no plan (#1593).
    pub fn without_files(&self, left_out: impl Fn(&str) -> bool) -> Self {
        let kept = |files: &BTreeSet<String>| -> BTreeSet<String> {
            files
                .iter()
                .filter(|file| !left_out(file))
                .cloned()
                .collect()
        };
        Self {
            files: kept(&self.files),
            sure: kept(&self.sure),
            named: kept(&self.named),
        }
    }

    /// These files but those `pulls` change that no step's text names: waiting for those pull
    /// requests settles them, with the commits that went into them (#1582).
    fn without(&self, pulls: &[&OpenPull]) -> Self {
        let settled = |file: &String| pulls.iter().any(|pull| pull.files.contains(file));
        Self {
            files: self
                .files
                .iter()
                .filter(|file| !settled(file) || self.named.contains(*file))
                .cloned()
                .collect(),
            sure: self
                .sure
                .iter()
                .filter(|file| !settled(file))
                .cloned()
                .collect(),
            named: self.named.clone(),
        }
    }
}

/// The files each step changes for sure, by step id: its commit's, or none yet for a step
/// whose pull request's diff stands for them.
pub type ChangedFiles = BTreeMap<String, BTreeSet<String>>;

/// The files a step that ended as `state` changed, if it made a commit.
pub fn step_changed_files(state: &StepState) -> Option<BTreeSet<String>> {
    let StepState::Done {
        evidence: Some(evidence),
        ..
    } = state
    else {
        return None;
    };
    let git = evidence.git.as_ref()?;
    git.commit.as_ref()?;
    Some(git.files.iter().cloned().collect())
}

/// The files the steps of `plan` change: `changed` (by step) in place of what a step's text
/// names, once a step has a commit or a pull request (see [`files_changed`]).
pub fn plan_files(plan: &Plan, changed: &ChangedFiles) -> PlanFiles {
    let mut files = PlanFiles::default();
    for step in &plan.steps {
        match changed.get(&step.id) {
            Some(real) => files.add_sure(real),
            None => files.add_named(files_changed(&step.prompt)),
        }
    }
    files
}

/// Whether two file paths name the same file: the same path, or a bare name and a path that
/// ends with it.
pub(super) fn same_file(a: &str, b: &str) -> bool {
    a == b || a.ends_with(&format!("/{b}")) || b.ends_with(&format!("/{a}"))
}

/// "This plan changes ui/app.js, src/plan.rs": the start of an overlap's warning.
fn changes(files: &[String]) -> String {
    format!("This plan changes {}", files.join(", "))
}

/// "a", "a and b", "a, b and c".
pub(super) fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The files `mine` and running plan `theirs` both change, as an overlap with it names them
/// (#2034).
pub fn both_change(mine: &PlanFiles, theirs: &Running) -> Vec<String> {
    let theirs = Running {
        pulls: Vec::new(),
        ..theirs.clone()
    };
    overlaps(mine, &[], std::slice::from_ref(&theirs), &[], false)
        .into_iter()
        .next()
        .map(|overlap| overlap.files)
        .unwrap_or_default()
}

/// A pull request open in a repository, and the files it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPull {
    pub number: u64,
    pub title: String,
    pub files: BTreeSet<String>,
}

const PULLS_QUERY: &str = "query WaitPulls($owner: String!, $name: String!) { \
    repository(owner: $owner, name: $name) { pullRequests(states: OPEN, first: 50, \
    orderBy: {field: UPDATED_AT, direction: DESC}) { nodes { number title \
    files(first: 100) { nodes { path } } } } } }";

/// The open pull requests of `repo` (the 50 updated last), with the files they change.
pub async fn open_pulls(api: &dyn Api, repo: &str) -> Result<Vec<OpenPull>> {
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| anyhow!("{repo} isn't owner/repo"))?;
    let reply = api
        .graphql(PULLS_QUERY, json!({ "owner": owner, "name": name }))
        .await?;
    if let Some(error) = reply.errors.first() {
        bail!("{}", error.message);
    }
    let nodes = reply.data["repository"]["pullRequests"]["nodes"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    Ok(nodes
        .iter()
        .filter_map(|node| {
            Some(OpenPull {
                number: node["number"].as_u64()?,
                title: node["title"].as_str().unwrap_or_default().to_owned(),
                files: node["files"]["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|f| f["path"].as_str().map(str::to_owned))
                    .collect(),
            })
        })
        .collect())
}

/// Files a plan shares with a running plan or an open pull request, and how to run after it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overlap {
    /// The files both change: first those both change for sure, then those one side does.
    pub files: Vec<String>,
    /// How many sides (1 or 2) change each of `files` for sure, as a commit or a pull
    /// request's diff says; files guessed from step text on both sides aren't in it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sure: BTreeMap<String, u8>,
    /// The running plan that touches them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<u64>,
    /// The open pull request (the running plan's, or one of its own) that touches them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<u64>,
    /// The running plan's open pull requests, in the plans' tracker repository, when the
    /// files come only from their diffs: waiting for them settles it without waiting for the
    /// rest of the plan (#1582).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulls: Vec<u64>,
    /// What the warning says.
    pub message: String,
    /// The `wait:` line **Run after it** adds; none when the plan can't wait for it (a pull
    /// request outside the plans' tracker repository).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<Wait>,
}

impl Overlap {
    /// The plan check's warning, with **Run after it** when the plan can wait for it; when it
    /// comes only from the running plan's [`Self::pulls`], **Wait for #N** for each of them
    /// first, then **Run after plan N**.
    pub fn problem(&self) -> Problem {
        let fix = |label: String, wait: &Wait| Fix {
            label,
            edits: vec![Edit::AddHeader {
                header: "wait",
                value: wait.to_string(),
            }],
        };
        let mut fixes: Vec<Fix> = self
            .pull_waits()
            .map(|wait| fix(format!("Wait for {wait}"), &wait))
            .collect();
        if let Some(wait) = &self.wait {
            let label = if fixes.is_empty() {
                "Run after it".to_owned()
            } else {
                format!("Run after {wait}")
            };
            fixes.push(fix(label, wait));
        }
        Problem {
            step: None,
            claim: None,
            code: Some("plan_overlap"),
            error: false,
            info: false,
            message: self.message.clone(),
            fixes,
        }
    }

    /// The waits for each of [`Self::pulls`].
    fn pull_waits(&self) -> impl Iterator<Item = Wait> + '_ {
        self.pulls
            .iter()
            .map(|number| Wait::Issue(NamedIssue::Local(*number)))
    }

    /// Its warning naming `files`, those of [`Self::files`] that make a plan wait, then
    /// `too`, the shared docs it changes besides, which make none (#2034): "This plan changes
    /// ui/app.js (README.md too, which makes no wait), like plan 7 (Parser)".
    pub fn naming(&self, files: &[String], too: &[String]) -> String {
        let Some(like) = self.message.strip_prefix(&changes(&self.files)) else {
            return self.message.clone();
        };
        let apart = match too {
            [] => String::new(),
            [one] => format!(" ({one} too, which makes no wait)"),
            many => format!(" ({} too, which make no wait)", listed(many)),
        };
        format!("{}{apart}{like}", changes(files))
    }

    /// The `wait:` lines that settle it waiting least: one for each of [`Self::pulls`], else
    /// [`Self::wait`].
    pub fn narrowest_waits(&self) -> Vec<Wait> {
        if self.pulls.is_empty() {
            self.wait.iter().cloned().collect()
        } else {
            self.pull_waits().collect()
        }
    }

    /// Whether waiting for `wait` waits for what this overlaps with.
    pub fn waited_by(&self, wait: &Wait) -> bool {
        match wait {
            Wait::Plan(n) => self.plan == Some(*n),
            // One of a running plan's pull requests settles it only when it is all it shares.
            Wait::Issue(issue) if self.plan.is_some() => self.pulls == [issue.number()],
            Wait::Issue(issue) => self.pull == Some(issue.number()),
        }
    }
}

/// Where the files a plan changes (`files`, waiting for `waits`) overlap with those of the
/// plans running beside it (`running`, not itself) and the open pull requests of its
/// repository (`pulls`, not its own): one overlap for each, a running plan with its open pull
/// requests, whose diffs stand for the files their steps change. Those changed for sure on
/// more sides come first. `pulls_waitable` says whether those pull requests are in the plans'
/// tracker repository, so that the plan can wait for one. Waiting for one of a running plan's
/// pull requests leaves out the files it changes, but those its steps' text names; when the
/// files come only from its pull requests, the overlap names them ([`Overlap::pulls`]), so that
/// the plan can wait for them rather than the whole plan (#1582).
pub fn overlaps(
    files: &PlanFiles,
    waits: &[Wait],
    running: &[Running],
    pulls: &[OpenPull],
    pulls_waitable: bool,
) -> Vec<Overlap> {
    // The files both change, those changed for sure on more sides first, and how many sides
    // change each for sure.
    let shared = |theirs: &PlanFiles| -> (Vec<String>, BTreeMap<String, u8>) {
        let mut both: BTreeMap<String, u8> = BTreeMap::new();
        for mine in &files.files {
            let Some(other) = theirs.files.iter().find(|t| same_file(mine, t)) else {
                continue;
            };
            let name = if other.len() > mine.len() {
                other
            } else {
                mine
            };
            let sure = u8::from(files.sure.contains(mine)) + u8::from(theirs.sure.contains(other));
            let kept = both.entry(name.clone()).or_default();
            *kept = (*kept).max(sure);
        }
        let mut names: Vec<String> = both.keys().cloned().collect();
        names.sort_by_key(|name| std::cmp::Reverse(both[name]));
        both.retain(|_, sure| *sure > 0);
        (names, both)
    };
    // Whether the plan changes any of `theirs`.
    let touches = |theirs: &BTreeSet<String>| {
        files
            .files
            .iter()
            .any(|mine| theirs.iter().any(|other| same_file(mine, other)))
    };
    // Whether the plan waits for pull request `number`: it can wait only for those of the
    // plans' tracker repository.
    let waits_for = |number: u64| pulls_waitable && waits.iter().any(|w| w.is_issue(number));
    let mut found = Vec::new();
    let mut theirs: BTreeSet<u64> = BTreeSet::new();
    for plan in running {
        let own: Vec<&OpenPull> = pulls
            .iter()
            .filter(|p| plan.pulls.contains(&p.number))
            .collect();
        theirs.extend(own.iter().map(|p| p.number));
        let wait = Wait::Plan(plan.plan);
        if waits.contains(&wait) {
            continue;
        }
        let (waited, open): (Vec<&OpenPull>, Vec<&OpenPull>) =
            own.into_iter().partition(|p| waits_for(p.number));
        let mut touched = plan.files.without(&waited);
        for pull in &open {
            touched.add_sure(&pull.files);
        }
        let (both, sure) = shared(&touched);
        if both.is_empty() {
            continue;
        }
        let from: Vec<&OpenPull> = open.into_iter().filter(|p| touches(&p.files)).collect();
        // Waiting for those pull requests too settles it when its steps' text names none of
        // the files, nor a commit outside them changed one.
        let settled: Vec<&OpenPull> = waited.iter().chain(&from).copied().collect();
        let only_pulls = pulls_waitable && !touches(&plan.files.without(&settled).files);
        let what = match from.first() {
            Some(pull) => format!("open pull request #{}", pull.number),
            None => plan.title.clone(),
        };
        found.push(Overlap {
            message: format!("{}, like plan {} ({what})", changes(&both), plan.plan),
            files: both,
            sure,
            plan: Some(plan.plan),
            pull: from.first().map(|p| p.number),
            pulls: if only_pulls {
                from.iter().map(|p| p.number).collect()
            } else {
                Vec::new()
            },
            wait: Some(wait),
        });
    }
    for pull in pulls.iter().filter(|p| !theirs.contains(&p.number)) {
        let mut touched = PlanFiles::default();
        touched.add_sure(&pull.files);
        let (both, sure) = shared(&touched);
        if both.is_empty() || waits_for(pull.number) {
            continue;
        }
        found.push(Overlap {
            message: format!(
                "{}, like open pull request #{} ({})",
                changes(&both),
                pull.number,
                pull.title
            ),
            files: both,
            sure,
            plan: None,
            pull: Some(pull.number),
            pulls: Vec::new(),
            wait: pulls_waitable.then_some(Wait::Issue(NamedIssue::Local(pull.number))),
        });
    }
    found.sort_by_key(|o| std::cmp::Reverse(o.sure.values().max().copied().unwrap_or(0)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Kind;
    use crate::tracker::{GqlError, Reply};
    use async_trait::async_trait;
    use serde_json::Value;

    #[test]
    fn wait_lines_parse_into_issues_and_plans_and_refuse_anything_else() {
        let plan = Plan::parse(
            "kind: feature\nwait: #1037\nwait: acme/app#12\nwait: plan 187\na @w:f Do it",
        )
        .unwrap();
        assert_eq!(
            plan.waits,
            vec![
                Wait::Issue(NamedIssue::Local(1037)),
                Wait::Issue(NamedIssue::Qualified {
                    repo: "acme/app".into(),
                    number: 12
                }),
                Wait::Plan(187),
            ]
        );
        assert_eq!(plan.kind, Some(Kind::Feature));
        assert_eq!(
            plan.waits
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["#1037", "acme/app#12", "plan 187"]
        );
        // As a string, both ways.
        let json = serde_json::to_string(&plan.waits).unwrap();
        assert_eq!(json, r##"["#1037","acme/app#12","plan 187"]"##);
        assert_eq!(
            serde_json::from_str::<Vec<Wait>>(&json).unwrap(),
            plan.waits
        );

        for (text, said) in [
            ("wait: soon\na @w:f Do", "line 1: wait: takes an issue"),
            (
                "wait: plan\na @w:f Do",
                "line 1: wait: plan needs the plan's number",
            ),
            (
                "wait: plan 0\na @w:f Do",
                "wait: plan needs the plan's number",
            ),
            (
                "wait: #3\nwait: 3\na @w:f Do",
                "line 2: wait: #3 is given twice",
            ),
            (
                "wait: plan 4\nwait: Plan 4\na @w:f Do",
                "line 2: wait: plan 4 is given twice",
            ),
        ] {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(said), "{text:?}: {err}");
        }
    }

    #[test]
    fn the_wait_check_refuses_an_unknown_plan_and_an_issue_outside_the_tracker_repository() {
        let plan = Plan::parse(
            "wait: #5\nwait: Acme/App#6\nwait: other/repo#7\nwait: plan 3\nwait: plan 9\n\
             a @w:f Do",
        )
        .unwrap();
        let errors = check(&plan.waits, Some("acme/app"), |n| n == 3);
        assert_eq!(errors.len(), 2, "{errors:#?}");
        assert!(
            errors[0].starts_with(
                "wait: other/repo#7 is outside the plans' tracker repository (acme/app)"
            ),
            "{}",
            errors[0]
        );
        assert!(
            errors[1].starts_with("wait: there is no plan 9"),
            "{}",
            errors[1]
        );

        // Without a tracker repository, a bare number names nothing.
        let errors = check(&plan.waits, None, |_| true);
        assert!(errors[0].starts_with("wait: #5 needs the plans' tracker repository"));
        assert!(errors[1].contains("Acme/App#6 is outside"), "{errors:#?}");

        // Run after it refuses a wait that would never end.
        let waiting = BTreeMap::from([(5, vec![4]), (4, vec![3])]);
        assert!(waits_through(&waiting, 5, 3));
        assert!(!waits_through(&waiting, 3, 5));
    }

    #[test]
    fn an_issue_wait_is_met_when_it_closes_as_completed_and_waits_for_the_owner_otherwise() {
        let issue = NamedIssue::Local(1037);
        let seen = |open, pull_request, merged, reason: Option<&str>| {
            Ok(Some(IssueSeen {
                title: "Settings page".into(),
                pull_request,
                open,
                merged,
                reason: reason.map(str::to_owned),
            }))
        };
        assert_eq!(
            issue_status(&issue, "acme/app", seen(true, false, false, None)),
            Status::Waiting("Waiting for #1037 (Settings page) to merge".into())
        );
        assert_eq!(
            issue_status(
                &issue,
                "acme/app",
                seen(false, false, false, Some("COMPLETED"))
            ),
            Status::Met
        );
        assert_eq!(
            issue_status(
                &issue,
                "acme/app",
                seen(false, false, false, Some("NOT_PLANNED"))
            ),
            Status::Blocked(
                "Waiting for you: #1037 (Settings page) was closed as not planned".into()
            )
        );
        assert_eq!(
            issue_status(&issue, "acme/app", seen(false, true, true, None)),
            Status::Met
        );
        assert_eq!(
            issue_status(&issue, "acme/app", seen(false, true, false, None)),
            Status::Blocked(
                "Waiting for you: pull request #1037 (Settings page) was closed without being \
                 merged"
                    .into()
            )
        );
        assert_eq!(
            issue_status(&issue, "acme/app", Ok(None)),
            Status::Blocked(
                "Waiting for you: there is no issue or pull request #1037 in acme/app".into()
            )
        );
        // GitHub unreachable: it keeps waiting, and asks again.
        let Status::Waiting(text) = issue_status(&issue, "acme/app", Err(anyhow!("offline")))
        else {
            panic!("an unreadable issue keeps waiting")
        };
        assert!(text.contains("GitHub couldn't be asked: offline"), "{text}");
    }

    struct Fake(Value, Vec<GqlError>);

    #[async_trait]
    impl Api for Fake {
        async fn graphql(&self, _query: &str, _variables: Value) -> Result<Reply> {
            Ok(Reply {
                data: self.0.clone(),
                errors: self.1.clone(),
                retry_after: None,
            })
        }
    }

    #[tokio::test]
    async fn github_says_what_a_wait_and_the_open_pull_requests_are() {
        let issue = Fake(
            json!({ "repository": { "issueOrPullRequest": {
                "__typename": "Issue", "title": "Settings page", "state": "CLOSED",
                "stateReason": "NOT_PLANNED",
            } } }),
            Vec::new(),
        );
        let seen = read_issue(&issue, "acme/app", 1037).await.unwrap().unwrap();
        assert!(!seen.open && !seen.pull_request);
        assert_eq!(seen.reason.as_deref(), Some("NOT_PLANNED"));
        let missing = Fake(
            json!({ "repository": { "issueOrPullRequest": null } }),
            vec![GqlError {
                message: "Could not resolve".into(),
                kind: Some("NOT_FOUND".into()),
                path: Vec::new(),
            }],
        );
        assert_eq!(read_issue(&missing, "acme/app", 9).await.unwrap(), None);
        let pulls = Fake(
            json!({ "repository": { "pullRequests": { "nodes": [
                { "number": 1082, "title": "Plan card", "files": { "nodes": [
                    { "path": "ui/app.js" }, { "path": "ui/app.css" },
                ] } },
            ] } } }),
            Vec::new(),
        );
        let open = open_pulls(&pulls, "acme/app").await.unwrap();
        assert_eq!(open[0].number, 1082);
        assert_eq!(
            open[0].files,
            BTreeSet::from(["ui/app.css".to_owned(), "ui/app.js".to_owned()])
        );
    }

    /// Saves a run of plan `plan` (resuming `resumes`) whose steps ended as `states` says.
    fn saved(
        dir: &Path,
        text: &str,
        plan: u64,
        resumes: Option<&str>,
        states: &[(&str, StepState)],
    ) -> String {
        let parsed = Plan::parse(text).unwrap();
        let states = states
            .iter()
            .map(|(id, state)| ((*id).to_owned(), state.clone()))
            .collect();
        let mut run = RunRecord::new("boss", "id", text, &parsed, &states, 1);
        run.id = format!("run-{plan}");
        run.plan = Some(plan);
        run.resumes = resumes.map(str::to_owned);
        run.save(dir).unwrap();
        run.id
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
        }
    }

    #[test]
    fn a_plan_wait_is_met_once_the_plan_is_done_with_its_pull_requests_merged() {
        let dir = tempfile::tempdir().unwrap();
        let none = Ending::default();
        let text = "make @w:f Change ui/app.js\nship after make pr @w:f Open it";
        let running = vec![Running {
            plan: 7,
            run: "run-7".into(),
            title: "Change ui/app.js".into(),
            ..Running::default()
        }];
        assert_eq!(
            plan_status(dir.path(), &running, &none, 7, None),
            Status::Waiting(
                "Waiting for plan 7 (Change ui/app.js) to finish and merge its pull requests"
                    .into()
            )
        );
        // Just ended, not saved yet: it still waits.
        assert!(matches!(
            plan_status(dir.path(), &[], &none, 7, Some("Change ui/app.js")),
            Status::Waiting(_)
        ));
        assert!(!known_plan(dir.path(), &[], &none, 7));
        assert!(known_plan(dir.path(), &running, &none, 7));

        saved(
            dir.path(),
            text,
            7,
            None,
            &[
                ("make", done("changed")),
                ("ship", done("Pull request #12 was merged: https://x")),
            ],
        );
        assert!(known_plan(dir.path(), &[], &none, 7));
        assert_eq!(plan_status(dir.path(), &[], &none, 7, None), Status::Met);
        assert_eq!(
            plan_status(dir.path(), &[], &none, 8, None),
            Status::Blocked("Waiting for you: there is no plan 8".into())
        );
    }

    #[test]
    fn a_failed_or_unmerged_plan_leaves_the_wait_for_the_owner_until_a_resume_finishes_it() {
        let dir = tempfile::tempdir().unwrap();
        let none = Ending::default();
        let text = "make @w:f Change ui/app.js\nship after make pr @w:f Open it";
        let failed = saved(
            dir.path(),
            text,
            7,
            None,
            &[
                ("make", StepState::failed(Some("w".into()), "boom".into())),
                ("ship", StepState::Skipped { reason: "x".into() }),
            ],
        );
        assert_eq!(
            plan_status(dir.path(), &[], &none, 7, None),
            Status::Blocked(
                "Waiting for you: plan 7 (Change ui/app.js) failed: step make failed".into()
            )
        );
        // Resumed as plan 9: it waits for that run.
        let resuming = vec![Running {
            plan: 9,
            run: "run-9".into(),
            resumes: Some(failed.clone()),
            title: "Change ui/app.js".into(),
            ..Running::default()
        }];
        assert_eq!(
            plan_status(dir.path(), &resuming, &none, 7, None),
            Status::Waiting(
                "Waiting for plan 7, resumed as plan 9 (Change ui/app.js), to finish and merge \
                 its pull requests"
                    .into()
            )
        );
        // Its pull request was closed without being merged.
        saved(
            dir.path(),
            text,
            9,
            Some(&failed),
            &[
                ("make", done("changed")),
                (
                    "ship",
                    done("Pull request #12 was closed without being merged: https://x"),
                ),
            ],
        );
        assert_eq!(
            plan_status(dir.path(), &[], &none, 7, None),
            Status::Blocked(
                "Waiting for you: plan 7 (Change ui/app.js), resumed as plan 9 failed: its pull \
                 request #12 closed without being merged"
                    .into()
            )
        );
        let dir = tempfile::tempdir().unwrap();
        saved(
            dir.path(),
            text,
            7,
            None,
            &[(
                "make",
                StepState::Cancelled {
                    peer: None,
                    by: "you".into(),
                },
            )],
        );
        let Status::Blocked(text) = plan_status(dir.path(), &[], &none, 7, None) else {
            panic!("a cancelled plan waits for the owner")
        };
        assert!(text.ends_with("was cancelled"), "{text}");
    }

    /// Issue #1763: a plan whose run has ended here but whose record isn't saved yet (its
    /// tracking finishes on GitHub first) is known to a `wait: plan N` check, and a wait for
    /// it, or for the plan its run resumes, is neither met nor failed until that record is
    /// saved: then the record says. A plan that never ran here is still refused.
    #[test]
    fn a_plan_that_ended_is_known_and_waited_for_until_its_record_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let text = "make @w:f Change ui/app.js\nship after make pr @w:f Open it";
        let merged = [
            ("make", done("changed")),
            ("ship", done("Pull request #12 was merged: https://x")),
        ];
        let ending = Ending::default();
        let ended = |plan: u64, resumes: Option<&str>| Running {
            plan,
            run: format!("run-{plan}"),
            resumes: resumes.map(str::to_owned),
            title: "Change ui/app.js".into(),
            ..Running::default()
        };
        let mark = ending.mark(ended(7, None));
        let waits = Plan::parse("wait: plan 7\nwait: plan 8\nnext @w:f Go")
            .unwrap()
            .waits;
        assert_eq!(
            check(&waits, None, |n| known_plan(dir.path(), &[], &ending, n)),
            ["wait: there is no plan 8: name a plan that is running or ran here"]
        );
        assert_eq!(
            plan_status(dir.path(), &[], &ending, 7, None),
            Status::Waiting(
                "Waiting for plan 7 (Change ui/app.js) to finish and merge its pull requests"
                    .into()
            )
        );
        saved(dir.path(), text, 7, None, &merged);
        drop(mark);
        assert!(known_plan(dir.path(), &[], &ending, 7));
        assert_eq!(plan_status(dir.path(), &[], &ending, 7, None), Status::Met);
        assert!(!known_plan(dir.path(), &[], &ending, 8));

        // Plan 3 failed, and the run that resumes it as plan 9 has ended: plan 3 hasn't failed
        // until that run's record says so.
        let failed = saved(
            dir.path(),
            text,
            3,
            None,
            &[
                ("make", StepState::failed(Some("w".into()), "boom".into())),
                ("ship", StepState::Skipped { reason: "x".into() }),
            ],
        );
        let mark = ending.mark(ended(9, Some(&failed)));
        assert_eq!(
            plan_status(dir.path(), &[], &ending, 3, None),
            Status::Waiting(
                "Waiting for plan 3, resumed as plan 9 (Change ui/app.js), to finish and merge \
                 its pull requests"
                    .into()
            )
        );
        saved(dir.path(), text, 9, Some(&failed), &merged);
        drop(mark);
        assert_eq!(plan_status(dir.path(), &[], &ending, 3, None), Status::Met);
    }

    /// The plan view names the plan running here that works on what a wait waits for (#1399):
    /// the plan it waits for, or the run that goes on with it once it was resumed, and for an
    /// issue a plan working on it, in the plans' tracker repository unless the wait names
    /// another.
    #[test]
    fn the_plan_working_on_a_wait_is_that_plan_its_resume_or_one_working_on_the_issue() {
        let dir = tempfile::tempdir().unwrap();
        let text = "make @w:f Change ui/app.js\nship after make pr @w:f Open it";
        let failed = saved(
            dir.path(),
            text,
            7,
            None,
            &[
                ("make", StepState::failed(Some("w".into()), "boom".into())),
                ("ship", StepState::Skipped { reason: "x".into() }),
            ],
        );
        let running = vec![
            Running {
                plan: 9,
                run: "run-9".into(),
                resumes: Some(failed),
                ..Running::default()
            },
            Running {
                plan: 11,
                issues: vec![NamedIssue::Qualified {
                    repo: "Acme/App".into(),
                    number: 1393,
                }],
                ..Running::default()
            },
        ];
        let (runs, repo) = (dir.path(), Some("acme/app"));
        let working = |wait: Wait| working_plan(runs, &running, &wait, repo).map(|r| r.plan);
        assert_eq!(working(Wait::Plan(9)), Some(9));
        assert_eq!(working(Wait::Plan(7)), Some(9), "resumed as plan 9");
        assert_eq!(working(Wait::Plan(8)), None);
        let issue = |repo: Option<&str>, number| {
            Wait::Issue(match repo {
                Some(repo) => NamedIssue::Qualified {
                    repo: repo.into(),
                    number,
                },
                None => NamedIssue::Local(number),
            })
        };
        assert_eq!(working(issue(None, 1393)), Some(11));
        assert_eq!(working(issue(Some("acme/app"), 1393)), Some(11));
        assert_eq!(working(issue(Some("other/repo"), 1393)), None);
        assert_eq!(working(issue(None, 1394)), None);
    }

    #[test]
    fn the_files_a_step_names_are_paths_in_its_text() {
        let files = files_named(
            "Change `src/plan.rs` and ui/app.js (the card), README.md, then \
             tests/ui.rs:42. See https://github.com/acme/app/blob/main/x.rs, \
             owner/repo, e.g. v1.2, a@b.md and C:\\work\\notes.txt.",
        );
        assert_eq!(
            files.into_iter().collect::<Vec<_>>(),
            ["README.md", "src/plan.rs", "tests/ui.rs", "ui/app.js"]
        );
    }

    #[test]
    fn the_overlap_check_lists_the_shared_files_and_who_touches_them_with_run_after_it() {
        let plan = Plan::parse(
            "a @w:f Change ui/app.js and src/plan.rs\nb @w:f Then docs/x.md and plan.rs",
        )
        .unwrap();
        let files = plan_files(&plan, &ChangedFiles::new());
        let running = vec![
            Running {
                plan: 175,
                title: "Plan card".into(),
                files: PlanFiles::guessed(["ui/index.html"]),
                pulls: vec![1082],
                ..Running::default()
            },
            Running {
                plan: 176,
                title: "Parser".into(),
                files: PlanFiles::guessed(["src/plan.rs"]),
                ..Running::default()
            },
            Running {
                plan: 177,
                title: "Elsewhere".into(),
                files: PlanFiles::guessed(["src/runs.rs"]),
                ..Running::default()
            },
        ];
        let pulls = vec![
            OpenPull {
                number: 1082,
                title: "Plan card".into(),
                files: BTreeSet::from(["ui/app.js".to_owned()]),
            },
            OpenPull {
                number: 1090,
                title: "Docs".into(),
                files: BTreeSet::from(["docs/x.md".to_owned(), "README.md".to_owned()]),
            },
        ];
        let found = overlaps(&files, &[], &running, &pulls, true);
        let messages: Vec<&str> = found.iter().map(|o| o.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "This plan changes ui/app.js, like plan 175 (open pull request #1082)",
                "This plan changes docs/x.md, like open pull request #1090 (Docs)",
                "This plan changes src/plan.rs, like plan 176 (Parser)",
            ]
        );
        assert_eq!(found[0].files, ["ui/app.js"]);
        assert_eq!((found[0].plan, found[0].pull), (Some(175), Some(1082)));
        // The pull requests' diffs are sure on their side; the guess on this one isn't.
        assert_eq!(found[0].sure, BTreeMap::from([("ui/app.js".to_owned(), 1)]));
        assert!(found[2].sure.is_empty());

        // Run after it adds the wait: line for the plan, or the pull request. (Plan 175 shares
        // only #1082's diff, so waiting for #1082 comes first there.)
        let fix = &found[2].problem().fixes[0];
        assert_eq!(fix.label, "Run after it");
        assert_eq!(
            fix.edits,
            [Edit::AddHeader {
                header: "wait",
                value: "plan 176".into()
            }]
        );
        let problem = found[1].problem();
        assert!(!problem.error);
        assert_eq!(problem.code, Some("plan_overlap"));
        assert_eq!(
            problem.fixes[0].edits,
            [Edit::AddHeader {
                header: "wait",
                value: "#1090".into()
            }]
        );
        // A pull request outside the plans' tracker repository can't be waited for.
        let elsewhere = overlaps(&files, &[], &[], &pulls, false);
        assert!(elsewhere.iter().all(|o| o.wait.is_none()));
        assert!(elsewhere.iter().all(|o| o.problem().fixes.is_empty()));

        // What it already waits for is no overlap.
        let waits = [Wait::Plan(175), Wait::Issue(NamedIssue::Local(1090))];
        let left = overlaps(&files, &waits, &running, &pulls, true);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].plan, Some(176));
        assert!(left[0].waited_by(&Wait::Plan(176)));
    }

    /// Plan 698, running (#1582): its step `links` committed src/x.rs, which its open pull
    /// request #7 changes, and no step's text names that file; a later step changes
    /// docs/links.md and the files `more` names.
    fn plan_698(more: &str) -> (Running, OpenPull) {
        let plan = Plan::parse(&format!(
            "links @w:f Open repository links in a new tab\nship after links pr @w:f\n\
             docs after ship @w:f Change docs/links.md{more}"
        ))
        .unwrap();
        // The commit, and the pull request's diff standing for its step.
        let changed = ChangedFiles::from([
            ("links".to_owned(), BTreeSet::from(["src/x.rs".to_owned()])),
            ("ship".to_owned(), BTreeSet::new()),
        ]);
        let running = Running {
            plan: 698,
            title: "Repository links".into(),
            files: plan_files(&plan, &changed),
            pulls: vec![7],
            ..Running::default()
        };
        let pull = OpenPull {
            number: 7,
            title: "Open repository links in a new tab".into(),
            files: BTreeSet::from(["src/x.rs".to_owned()]),
        };
        (running, pull)
    }

    /// A plan that changes src/x.rs and waits for #7 still overlaps with plan 698 when a later
    /// step of plan 698 names src/x.rs too (#1582): only waiting for the plan settles that.
    #[test]
    fn a_running_plans_step_naming_the_file_still_overlaps_past_a_wait_for_its_pull_request() {
        let (running, pull) = plan_698(" and src/x.rs");
        let plan = Plan::parse("wait: #7\nfix @w:f Change src/x.rs").unwrap();
        let files = plan_files(&plan, &ChangedFiles::new());
        let found = overlaps(&files, &plan.waits, &[running], &[pull], true);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(
            found[0].message,
            "This plan changes src/x.rs, like plan 698 (Repository links)"
        );
        assert_eq!((found[0].plan, found[0].pull), (Some(698), None));
        // #7's diff, and the commit in it, are left out: what is left is the later step's guess.
        assert!(found[0].sure.is_empty(), "{found:#?}");
        assert!(found[0].pulls.is_empty());
        assert_eq!(
            found[0].problem().fixes,
            [Fix {
                label: "Run after it".into(),
                edits: vec![Edit::AddHeader {
                    header: "wait",
                    value: "plan 698".into()
                }],
            }]
        );
        assert!(!found[0].waited_by(&plan.waits[0]));
    }

    /// A plan that doesn't wait shares src/x.rs and src/y.rs with plan 698 only through its open
    /// pull requests #7 and #8 (#1582): the plan check offers to wait for each first, then for
    /// the plan; not for #9, which changes neither. Waiting for #7 leaves #8 to wait for. A
    /// pull request outside the plans' tracker repository can't be waited for: only the plan.
    #[test]
    fn an_overlap_only_through_open_pull_requests_offers_waiting_for_each_before_the_plan() {
        let (mut running, seven) = plan_698("");
        running.pulls.extend([8, 9]);
        let pull = |number: u64, file: &str| OpenPull {
            number,
            title: format!("Pull request {number}"),
            files: BTreeSet::from([file.to_owned()]),
        };
        let pulls = [seven, pull(8, "src/y.rs"), pull(9, "docs/z.md")];
        let running = [running];
        let plan = Plan::parse("fix @w:f Change src/x.rs and src/y.rs").unwrap();
        let files = plan_files(&plan, &ChangedFiles::new());
        let fix = |label: &str, value: &str| Fix {
            label: label.into(),
            edits: vec![Edit::AddHeader {
                header: "wait",
                value: value.into(),
            }],
        };
        let seven = Wait::Issue(NamedIssue::Local(7));

        let found = overlaps(&files, &[], &running, &pulls, true);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(
            found[0].message,
            "This plan changes src/x.rs, src/y.rs, like plan 698 (open pull request #7)"
        );
        assert_eq!(found[0].pulls, [7, 8]);
        assert_eq!(
            found[0].problem().fixes,
            [
                fix("Wait for #7", "#7"),
                fix("Wait for #8", "#8"),
                fix("Run after plan 698", "plan 698"),
            ]
        );
        assert!(!found[0].waited_by(&seven));

        let left = overlaps(&files, std::slice::from_ref(&seven), &running, &pulls, true);
        assert_eq!(left.len(), 1, "{left:#?}");
        assert_eq!(left[0].files, ["src/y.rs"]);
        assert_eq!(
            left[0].problem().fixes,
            [
                fix("Wait for #8", "#8"),
                fix("Run after plan 698", "plan 698")
            ]
        );
        assert!(left[0].waited_by(&Wait::Issue(NamedIssue::Local(8))));

        let elsewhere = overlaps(&files, &[], &running, &pulls, false);
        assert_eq!(
            elsewhere[0].problem().fixes,
            [fix("Run after it", "plan 698")]
        );
    }

    #[test]
    fn a_path_named_after_read_first_follow_or_see_is_not_counted() {
        let changed = |text: &str| files_changed(text).into_iter().collect::<Vec<_>>();
        // Plan 290's step (#1168): only the CSS it fixes counts.
        assert_eq!(
            changed(
                "Fix the outline on SVG text in ui/app.css. Read first: docs/ux-guidelines.md \
                 (the icons), ui/plan-graph.js and tests/ui.rs. Follow docs/ux-guidelines.md."
            ),
            ["ui/app.css"]
        );
        assert_eq!(
            changed(
                "Change src/plan.rs (see src/runs.rs, src/ui.rs), then README.md; following \
                 docs/style.md, update docs/x.md"
            ),
            ["README.md", "docs/x.md", "src/plan.rs"]
        );
        // "as ... does", and a list under "Read first:".
        assert_eq!(
            changed(
                "Add a button to ui/app.js as ui/plan-text.js does, e.g. src/a.rs.\n\
                 Read first:\n- src/plan/waits.rs\n- tests/plan_waits.test.cjs\n\
                 Then change src/ui.rs."
            ),
            ["src/a.rs", "src/ui.rs", "ui/app.js"]
        );
        // "following" reads only a file named next; "the following files" are changes.
        assert_eq!(
            changed("Change the following files: src/a.rs and src/b.rs"),
            ["src/a.rs", "src/b.rs"]
        );
        let plan = Plan::parse(
            "a @w:f Change ui/app.css. Read first: docs/ux-guidelines.md\n\
             b @w:f Follow docs/ux-guidelines.md and write docs/notes.md",
        )
        .unwrap();
        assert_eq!(
            plan_files(&plan, &ChangedFiles::new()),
            PlanFiles::guessed(["docs/notes.md", "ui/app.css"])
        );
        // Another plan that only reads the guidelines doesn't overlap.
        let running = [Running {
            plan: 241,
            title: "Guidelines".into(),
            files: PlanFiles::guessed(["docs/ux-guidelines.md"]),
            ..Running::default()
        }];
        let files = plan_files(&plan, &ChangedFiles::new());
        assert!(overlaps(&files, &[], &running, &[], true).is_empty());
    }

    #[test]
    fn a_steps_commit_replaces_its_guess_and_files_changed_on_both_sides_come_first() {
        let plan =
            Plan::parse("a @w:f Change ui/app.js and docs/x.md\nb after a @w:f Change ui/app.css")
                .unwrap();
        // A step's commit: what it changed, not what its text named.
        let key = iroh::SecretKey::generate();
        let mut evidence = crate::evidence::Evidence::new(
            crate::evidence::EvidenceKind::Task,
            "w",
            key.public(),
            key.public(),
            7,
        );
        let commit = |commit: Option<&str>| crate::evidence::GitCommit {
            branch: "p2p/boss/7-1".into(),
            base: "abc".into(),
            commit: commit.map(str::to_owned),
            files: vec!["ui/app.js".into(), "ui/index.html".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        };
        evidence.git = Some(commit(Some("def")));
        let ended = |evidence: crate::evidence::Evidence| StepState::Done {
            peer: "w".into(),
            output: "Did it".into(),
            evidence: Some(evidence),
            verified: true,
            patch: None,
            model: None,
            note: None,
        };
        let real = step_changed_files(&ended(evidence.clone())).unwrap();
        assert_eq!(
            real,
            BTreeSet::from(["ui/app.js".to_owned(), "ui/index.html".to_owned()])
        );
        // No commit, or a step still running: still the guess.
        evidence.git = Some(commit(None));
        assert_eq!(step_changed_files(&ended(evidence)), None);
        assert_eq!(step_changed_files(&StepState::Waiting), None);

        let changed = ChangedFiles::from([("a".to_owned(), real.clone())]);
        let mine = plan_files(&plan, &changed);
        assert_eq!(
            mine.files,
            BTreeSet::from([
                "ui/app.css".to_owned(),
                "ui/app.js".to_owned(),
                "ui/index.html".to_owned()
            ])
        );
        assert!(!mine.files.contains("docs/x.md"), "the guess is replaced");
        assert_eq!(mine.sure, real);

        // The other side: a running plan whose step committed ui/app.js, and one that names
        // the CSS and docs; an open pull request's diff is used for its side.
        let mut committed = PlanFiles::guessed(["docs/y.md"]);
        committed.add_sure(&BTreeSet::from(["ui/app.js".to_owned()]));
        let running = [
            Running {
                plan: 241,
                title: "Docs".into(),
                files: PlanFiles::guessed(["ui/app.css", "ui/index.html", "docs/x.md"]),
                ..Running::default()
            },
            Running {
                plan: 284,
                title: "Card".into(),
                files: committed,
                ..Running::default()
            },
        ];
        let pulls = [OpenPull {
            number: 1167,
            title: "Outline".into(),
            files: BTreeSet::from(["ui/app.css".to_owned()]),
        }];
        let found = overlaps(&mine, &[], &running, &pulls, true);
        let who: Vec<_> = found.iter().map(|o| (o.plan, o.pull)).collect();
        assert_eq!(
            who,
            [(Some(284), None), (Some(241), None), (None, Some(1167))]
        );
        // Both sides changed ui/app.js for sure: it comes first.
        assert_eq!(found[0].files, ["ui/app.js"]);
        assert_eq!(found[0].sure, BTreeMap::from([("ui/app.js".to_owned(), 2)]));
        // Plan 241's guess: ui/index.html is sure on this side only; docs/x.md isn't shared.
        assert_eq!(found[1].files, ["ui/index.html", "ui/app.css"]);
        assert_eq!(
            found[1].sure,
            BTreeMap::from([("ui/index.html".to_owned(), 1)])
        );
        assert_eq!(found[2].files, ["ui/app.css"]);
        assert_eq!(
            found[2].sure,
            BTreeMap::from([("ui/app.css".to_owned(), 1)])
        );
        assert_eq!(
            found[2].message,
            "This plan changes ui/app.css, like open pull request #1167 (Outline)"
        );
    }
}
