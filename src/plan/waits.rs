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
//! that adds the `wait:` line (see [`overlaps`]). A step's text says what it changes: only the
//! paths in a sentence that says the step changes them count, not those it cites as context
//! or cause, nor those it names to read, after "Read first" or "Follow" (see
//! [`changes_named`], #2346), and each keeps that sentence and its step
//! ([`PlanFiles::sentences`]): each overlap, and each wait made of one, keeps them as what made
//! it ([`Guess`]), and its owner can clear such a wait as not a real overlap (see
//! [`super::RunPauses::not_overlapping`]). Once a step has a commit or a pull request, what
//! they change replaces that guess (#1171).
//! A wait for one of a running plan's open pull requests settles the files it changes, and an
//! overlap only through such pull requests offers to wait for them before the plan (#1582).
//! Plan conventions with `wait: overlapping` add those `wait:` lines themselves, but for an
//! overlap only in their shared docs, or with a plan that hasn't started (#1593: see
//! [`super::conventions::Linked::overlap_waits`]). Such a wait for a plan ends before that plan
//! does once its pull requests have merged and none of its steps left may change files, such as
//! a sign-off that can't send back a step that does (#4172: see [`Running::settled`]).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::rework::may_rework;
use super::{Edit, Fix, NamedIssue, Plan, Problem, Step, StepState};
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

    /// A pull request number identifies work only in the wait's tracker repository.
    pub(crate) fn matches_pull(
        &self,
        host: &str,
        tracker: Option<&str>,
        pull: &crate::pulls::retry::PullRef,
    ) -> bool {
        matches!(self, Self::Issue(issue) if issue.number() == pull.number
            && issue.repo().or(tracker).is_some_and(|repo| pull.in_repo(host, repo)))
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

/// Whether `a` and `b` name the same issue or pull request as plan text writes them: the same
/// number, in the same repository (whatever its case) or both in the plan's own.
fn same_named(a: &NamedIssue, b: &NamedIssue) -> bool {
    a.number() == b.number()
        && match (a.repo(), b.repo()) {
            (None, None) => true,
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        }
}

/// Reads a `supersedes:` line's value (#2529) into `superseded`: the pull requests the plan
/// takes over, `#N` (in the repository of its steps' folders) or `owner/repo#N`, separated by
/// commas or spaces. Refuses one that isn't written so, one named twice, and one the plan
/// waits for (`waits`): it closes only once the plan's own pull request merges.
pub(crate) fn parse_supersedes(
    rest: &str,
    superseded: &mut Vec<NamedIssue>,
    waits: &[Wait],
) -> Result<()> {
    let entries: Vec<&str> = rest
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|entry| !entry.is_empty())
        .collect();
    if entries.is_empty() {
        bail!(
            "supersedes: needs the pull requests the plan takes over, e.g. supersedes: #2502, \
             owner/repo#7"
        );
    }
    for entry in entries {
        let number_ok = entry
            .rsplit_once('#')
            .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|d| d.is_ascii_digit()));
        let pull = NamedIssue::parse(entry)
            .filter(|_| number_ok)
            .ok_or_else(|| {
                anyhow!("supersedes: takes pull requests as #N or owner/repo#N, got {entry:?}")
            })?;
        if superseded.iter().any(|p| same_named(p, &pull)) {
            bail!("supersedes: {pull} is given twice");
        }
        for wait in waits {
            refuse_superseded_wait(wait, std::slice::from_ref(&pull))?;
        }
        superseded.push(pull);
    }
    Ok(())
}

/// Refuses `wait` when it waits for one of `superseded`, the pull requests the plan takes
/// over: that wait would never end, since such a pull request closes only once the plan's own
/// merges (#2529).
pub(crate) fn refuse_superseded_wait(wait: &Wait, superseded: &[NamedIssue]) -> Result<()> {
    match wait {
        Wait::Issue(issue) if superseded.iter().any(|p| same_named(p, issue)) => bail!(
            "wait: {issue} waits for a pull request the plan supersedes (supersedes: {issue}), \
             which closes only once the plan's own pull request merges: leave out the wait: line"
        ),
        _ => Ok(()),
    }
}

/// Refuses each of `waits` that waits for one of `superseded` once their repositories are
/// known (#2529): a bare `#N` wait is in the plans' tracker repository `tracker`, a bare `#N`
/// the plan supersedes in its steps' folders' repository `work`. Where those are the same,
/// `wait: #7` and `supersedes: owner/repo#7` (or the reverse) name one pull request, which
/// closes only once the plan's own merges. The problems, as errors.
pub fn check_superseded(
    waits: &[Wait],
    superseded: &[NamedIssue],
    tracker: Option<&str>,
    work: Option<&str>,
) -> Vec<String> {
    waits
        .iter()
        .filter_map(|wait| {
            let Wait::Issue(issue) = wait else {
                return None;
            };
            let waited = issue.repo().or(tracker)?;
            let pull = superseded.iter().find(|pull| {
                pull.number() == issue.number()
                    && pull
                        .repo()
                        .or(work)
                        .is_some_and(|repo| repo.eq_ignore_ascii_case(waited))
            })?;
            Some(format!(
                "wait: {issue} waits for a pull request the plan supersedes (supersedes: \
                 {pull}), which closes only once the plan's own pull request merges: leave out \
                 the wait: line"
            ))
        })
        .collect()
}

/// Whether `superseded`, a plan's `supersedes:` pull requests, names pull request `number` of
/// repository `repo` (`owner/repo`), which the plan's steps' folders are in: a bare `#N` is
/// one of theirs.
pub fn supersedes(superseded: &[NamedIssue], repo: &str, number: u64) -> bool {
    superseded.iter().any(|pull| {
        pull.number() == number && pull.repo().is_none_or(|r| r.eq_ignore_ascii_case(repo))
    })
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
    /// What made the overlap check guess that the plan, or the plan it waits for, changes
    /// [`Self::files`] (#2346): each step whose text says so, with that sentence, where no
    /// commit or pull request's diff does. Its card shows them, so that its owner can tell a
    /// real overlap from a path a step only cites.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guesses: Vec<Guess>,
    /// The plan conventions (`wait: overlapping`) added it for the files both change: a wait
    /// for a plan then ends once nothing left of that plan may change files (#4172: see
    /// [`Running::settled`]). A `wait:` line, or a wait added by hand, waits for all of it.
    /// None: a run kept by a release before #4172 doesn't say (see [`WaitOn::is_overlap`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap: Option<bool>,
    /// Only on the task card, never a condition for releasing the wait.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub work: Option<Box<WaitWork>>,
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
            guesses: Vec::new(),
            overlap: Some(false),
            work: None,
        }
    }

    /// Whether the plan conventions added it (see [`Self::overlap`]), as far as known.
    pub fn is_overlap(&self) -> bool {
        self.overlap == Some(true)
    }
}

/// The step doing the work a plan waits for (#4176). `stuck` is about
/// the step, not the wait: even a failed step's pull request can still be merged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitWork {
    pub plan: u64,
    pub task: u64,
    pub step: String,
    /// A wait for a whole plan doesn't already name its step's pull request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull: Option<u64>,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumes_plan: Option<u64>,
    pub peer: String,
    pub status: String,
    pub stuck: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<&'static str>,
}

/// What stops a pull request going on by itself. A normal wait for the boss to
/// merge, GitHub checks or a later automatic try doesn't need the owner, nor does a
/// plan sign-off that holds the merge until it is their turn (`signoff_due`), or a failing
/// main, even with the merge `held` too: the hold is due only once it alone keeps it from
/// merging (#4575).
/// `no_resume` says how the step ended when nothing resumes it.
pub(crate) fn pull_stuck(
    progress: Option<&crate::protocol::Progress>,
    held: bool,
    signoff_due: bool,
    no_resume: Option<&'static str>,
) -> Option<&'static str> {
    use crate::protocol::Waiting;

    if no_resume.is_some() {
        return no_resume;
    }
    let p = progress?;
    if p.merge_left || p.merge_owner || p.owner_merge.as_ref().is_some_and(|m| !m.approved) {
        Some("The owner needs to merge it")
    } else if p.merge_signoff {
        signoff_due.then_some("Waiting for a sign-off")
    } else if held && p.waiting == Some(Waiting::Merge) && p.main_failing.is_none() {
        Some("The merge is held")
    } else if p.waiting == Some(Waiting::Signoff) {
        Some("Waiting for a sign-off")
    } else if p.needs.is_some() || p.retry || p.waiting == Some(Waiting::Person) {
        Some("The step needs a person")
    } else {
        None
    }
}

/// A sentence of a step's text that says the step changes a file (#2346).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sentence {
    /// The step's id.
    pub step: String,
    /// The sentence, after the lead-in of the list it is an item of where that lead-in says
    /// the step changes what follows (see [`changes_named`]).
    pub text: String,
}

/// What made the overlap check guess that a plan changes files an overlap or a wait names
/// (#2346): a sentence of one of its steps' text that says the step changes them, where no
/// commit or pull request's diff says so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guess {
    /// The plan the overlap is with, or the wait waits for, when the step is one of its; none
    /// for a step of the plan whose overlap or wait it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<u64>,
    /// The step's id.
    pub step: String,
    /// The sentence (see [`Sentence::text`]).
    pub sentence: String,
    /// The files of the overlap or the wait it says the step changes.
    pub files: Vec<String>,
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
    /// The plan it waits for goes on, but nothing left of it may change files (#4172): the plan
    /// stops waiting for it, and this says why.
    Settled(String),
}

impl Status {
    /// Whether the plan stops waiting for it.
    pub fn over(&self) -> bool {
        matches!(self, Self::Met | Self::Settled(_))
    }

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
    /// The files the text of its steps that may still run names: what it may change once its
    /// pull requests have ended, and the commits that went into them with them (#5226).
    pub to_change: PlanFiles,
    /// Its open pull requests.
    pub pulls: Vec<u64>,
    /// The plans its `wait: plan N` lines wait for.
    pub waits_for: Vec<u64>,
    /// The issues it works on (#1399): the one its run is tracked on, those its steps name or
    /// are tracked on, each in its repository where known.
    pub issues: Vec<NamedIssue>,
    /// What is left of it once each pull request it opened has merged and none of its steps left
    /// may change files (#4172: see [`may_change_files`]). None until then, once a step failed or
    /// was stopped, with no step left (it is about to end, and how it ended says whether it is
    /// done), or when that isn't known.
    pub left: Option<Left>,
}

/// What is left of a running plan that changes no more files (see [`Running::left`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Left {
    /// Its steps that haven't ended, in the plan's order.
    pub steps: Vec<String>,
    /// The pull requests that merged.
    pub merged: Vec<u64>,
}

/// Whether `step` of `plan`, which hasn't ended, may still change files (#4172). An availability
/// step, a `@workiq` step and one that only reads change none; any other may change any,
/// whatever files its text names, as it may change more. A sign-off may change what the steps
/// that asking for changes at it runs again may (see [`may_rework`]): nothing where there are
/// none.
pub fn may_change_files(plan: &Plan, step: &Step) -> bool {
    let changes = |step: &Step| {
        !(step.approve || step.availability.is_some() || step.is_workiq() || step.read_only)
    };
    if step.approve {
        may_rework(plan, step).into_iter().any(changes)
    } else {
        changes(step)
    }
}

/// Whether asking for changes at `signoff` may run `step` of `plan` again (see [`may_rework`]).
pub fn may_run_again(plan: &Plan, signoff: &Step, step: &Step) -> bool {
    signoff.approve && may_rework(plan, signoff).iter().any(|s| s.id == step.id)
}

impl Running {
    /// Why a wait for an overlap with plan `waited` (this plan, or the one it resumes) ends
    /// before the plan does (#4172), if it does: "plan 7's pull request #5 merged; its remaining
    /// step `live` changes no files". None while the plan may still change files.
    pub fn settled(&self, waited: u64) -> Option<String> {
        let left = self.left.as_ref()?;
        let whose = if self.plan == waited {
            format!("plan {waited}'s")
        } else {
            format!("plan {waited} was resumed as plan {}, whose", self.plan)
        };
        let merged: Vec<String> = left.merged.iter().map(|n| format!("#{n}")).collect();
        let done = match merged.len() {
            0 => "steps that change files are done".to_owned(),
            1 => format!("pull request {} merged", merged[0]),
            _ => format!("pull requests {} merged", listed(&merged)),
        };
        let ids: Vec<String> = left.steps.iter().map(|id| format!("`{id}`")).collect();
        let (steps, verb) = match ids.len() {
            1 => ("step", "changes"),
            _ => ("steps", "change"),
        };
        Some(format!(
            "{whose} {done}; its remaining {steps} {} {verb} no files",
            listed(&ids)
        ))
    }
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

/// Why a wait for an overlap, `wait`, ends before the plan it is for does, if it does (see
/// [`Running::settled`]).
pub fn overlap_settled(runs_dir: &Path, running: &[Running], wait: &Wait) -> Option<String> {
    let Wait::Plan(n) = wait else {
        return None;
    };
    working_plan(runs_dir, running, wait, None)?.settled(*n)
}

/// Where wait `on`, for plan `n`, is, as [`plan_status`] says; one for an overlap is over too
/// once nothing left of that plan may change files (#4172).
pub fn plan_wait_status(
    runs_dir: &Path,
    running: &[Running],
    ending: &Ending,
    on: &WaitOn,
    n: u64,
    was_running: Option<&str>,
) -> Status {
    let status = plan_status(runs_dir, running, ending, n, was_running);
    if !on.is_overlap() || !matches!(status, Status::Waiting(_)) {
        return status;
    }
    overlap_settled(runs_dir, running, &on.wait).map_or(status, Status::Settled)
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
/// with a file extension, and a folder or a known extension. Also, with or without an
/// extension, a word that names a file no task may change for its name, as the policy names
/// them (`.env`, `.git/hooks/pre-commit`: [`crate::llm::policy::off_limits_name`], #2443): a
/// bare name only when it is a credential file's, an SSH key's or a protected file's
/// (`.gitmodules`), and a protected folder only with a path past it, not `.cursor` nor `.git`
/// alone; but not a word of letters alone (`credentials`) nor a name a call's parenthesis
/// follows (`.env("HOME", home)`). Links and addresses are not.
pub fn files_named(text: &str) -> BTreeSet<String> {
    let mut files = BTreeSet::new();
    let ends = |c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')');
    for piece in text.split_inclusive(ends) {
        let call = piece.ends_with('(');
        let word = piece.trim_end_matches(ends);
        if word.contains("://") || word.contains('@') {
            continue;
        }
        let marks = |c: char| {
            matches!(
                c,
                '`' | '"' | '\'' | '[' | ']' | '<' | '>' | '*' | '{' | '}'
            )
        };
        // The marks around it, also before a stop or a colon after them: `src/plan.rs`:.
        let word = word
            .trim_matches(marks)
            .trim_end_matches(['.', ':', '!', '?'])
            .trim_end_matches(marks);
        // A line number after it: src/plan.rs:42.
        let word = match word.rsplit_once(':') {
            Some((path, line)) if line.bytes().all(|b| b.is_ascii_digit()) => path,
            _ => word,
        };
        let path = word.replace('\\', "/");
        let path = path.trim_start_matches("./");
        if !path
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+'))
        {
            continue;
        }
        let name = path.rsplit('/').next().unwrap_or_default();
        let with_extension = name.rsplit_once('.').is_some_and(|(stem, extension)| {
            let extension_like = !extension.is_empty()
                && extension.len() <= 8
                && extension.starts_with(|c: char| c.is_ascii_alphabetic())
                && extension.chars().all(|c| c.is_ascii_alphanumeric());
            let in_folder = path.contains('/') && !path.starts_with('/') && !path.contains("//");
            let known = FILE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str());
            !stem.is_empty() && extension_like && (in_folder || known)
        });
        let off_limits = !call
            && !path.chars().all(char::is_alphabetic)
            && crate::llm::policy::off_limits_name(path);
        if with_extension || off_limits {
            files.insert(path.to_owned());
        }
    }
    files
}

/// Words that start naming files to read rather than change: `Read first: docs/x.md`,
/// `Follow docs/ux-guidelines.md`, `(see src/plan.rs)`.
const READ_WORDS: &[&str] = &["read", "reads", "follow", "follows", "see"];

/// Words that say the step changes the files named after them (#2346): `Change src/x.rs`,
/// `Add … to src/x.rs`, `Remove … from src/x.rs`, `Create docs/x.md`.
pub(super) const CHANGE_WORDS: &[&str] = &[
    "add",
    "append",
    "change",
    "create",
    "delete",
    "document",
    "drop",
    "edit",
    "extend",
    "fix",
    "give",
    "handle",
    "implement",
    "insert",
    "make",
    "modify",
    "move",
    "put",
    "refactor",
    "remove",
    "rename",
    "replace",
    "revert",
    "rewrite",
    "rework",
    "save",
    "set",
    "show",
    "simplify",
    "split",
    "tidy",
    "update",
    "wire",
    "write",
];

/// Words a change word follows as an instruction (`and update`, `then fix`, `to add`), not as
/// a noun or a verb with a subject (`the change in`, `plans that both change`).
const INSTRUCTING: &[&str] = &[
    "also", "and", "but", "first", "i", "instead", "just", "next", "now", "or", "please", "so",
    "then", "to", "we", "we'll", "you", "you'll",
];

/// Words that start a clause about something else than what the step changes (#2346): `the
/// claims file that scripts/evidence.py reads`, `because src/x.rs …`, `built with … (X)`.
const CLAUSE_WORDS: &[&str] = &[
    "although", "because", "built", "if", "since", "so", "that", "though", "unless", "until",
    "when", "where", "which", "while", "who", "whom", "whose",
];

/// Forms of "be" and "have", and modal verbs: they say what something is or does (`the
/// server is built with …`), and, after a path, what that file does (`src/x.rs has`).
const VERB_WORDS: &[&str] = &[
    "are", "can", "cannot", "could", "had", "has", "have", "is", "may", "might", "must", "should",
    "was", "were", "will", "would",
];

/// Verbs that name the path before them as what reads, runs or uses something (#2346):
/// `scripts/evidence.py reads`, `src/mcp.rs builds`.
const SUBJECT_VERBS: &[&str] = &[
    "asks",
    "builds",
    "calls",
    "checks",
    "describes",
    "did",
    "does",
    "follows",
    "imports",
    "includes",
    "invokes",
    "loads",
    "opens",
    "parses",
    "reads",
    "requires",
    "runs",
    "says",
    "sends",
    "serves",
    "starts",
    "uses",
];

/// Words that, right after a change word, start what it changes as a clause: `Change how
/// src/x.rs is counted`, `Change what is shown in ui/app.js`.
const OBJECT_WORDS: &[&str] = &["how", "what", "when", "where", "whether", "which"];

/// `word` without the marks around it, in lower case, with a typographic apostrophe as `'`.
pub(super) fn bare_word(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .replace('\u{2019}', "'")
        .to_lowercase()
}

/// Whether `word` ends a sentence: a full stop (not an abbreviation such as `e.g.`), a
/// question or exclamation mark, or a semicolon.
pub(super) fn ends_sentence(word: &str) -> bool {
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
pub(super) fn list_item(line: &str) -> bool {
    let line = line.trim_start();
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    line.starts_with(['-', '*', '+']) || (digits > 0 && line[digits..].starts_with(['.', ')']))
}

/// Whether a line is a heading: `## Tests`.
fn heading(line: &str) -> bool {
    let line = line.trim_start();
    let marks = line.len() - line.trim_start_matches('#').len();
    marks > 0 && line[marks..].starts_with(' ')
}

/// Whether `word` marks a list item: `-`, `*`, `+`, `1.` or `1)`.
pub(super) fn item_mark(word: &str) -> bool {
    let digits = word.trim_end_matches(['.', ')']);
    matches!(word, "-" | "*" | "+")
        || (!digits.is_empty()
            && digits.len() + 1 == word.len()
            && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `word` (bare) says "not": `not`, `never`, `no`, `don't`, `avoid` (#2443).
pub(super) fn negative(word: &str) -> bool {
    matches!(
        word,
        "avoid" | "avoiding" | "cannot" | "neither" | "never" | "no" | "nor" | "not" | "without"
    ) || word.ends_with("n't")
}

/// Whether `words[i]`, "leave" or "keep", starts what the step says it leaves as it is, to
/// the next change word (#2443): `leave X as it is`, `keep X unchanged`, `leave X alone`.
fn leaves_as_is(words: &[&str], i: usize) -> bool {
    if !matches!(
        bare_word(words[i]).as_str(),
        "keep" | "keeps" | "leave" | "leaves"
    ) {
        return false;
    }
    let rest: Vec<String> = words[i + 1..]
        .iter()
        .map(|word| bare_word(word))
        .take_while(|word| !CHANGE_WORDS.contains(&word.as_str()))
        .collect();
    rest.iter().enumerate().any(|(n, word)| {
        let is = |w: &String| matches!(w.as_str(), "are" | "is" | "was" | "were");
        matches!(
            word.as_str(),
            "alone" | "as-is" | "intact" | "unchanged" | "untouched"
        ) || (word == "as" && rest[n + 1..].iter().take(2).any(is))
    })
}

/// Whether `words[i]` is an "as" that starts a clause on what the step follows or does
/// likewise (#2443): `as X asks`, `as X does`, `as described in X`; not `as well as X`, `such
/// as X`, nor one that says how much or how (`as needed`, `as little as possible`). Nor one
/// right after the object of change word `words[changed]`, which names what that object
/// becomes (`Add the parser fixture as tests/x.json`), unless a participle follows it (`Add a
/// test as described in X`): the object is the words after the change word, none of them a
/// path, a preposition of place or the end of a phrase.
fn starts_as(words: &[&str], i: usize, changed: Option<usize>) -> bool {
    let bare = |at: usize| words.get(at).map(|w| bare_word(w)).unwrap_or_default();
    let before = i.checked_sub(1).map(bare).unwrap_or_default();
    let next = bare(i + 1);
    let object = |word: &&str| {
        let end = word.trim_end_matches(['"', '\'', '`', '*', '\u{201d}']);
        files_named(word).is_empty()
            && !end.ends_with([',', ';', ':', '.', '!', '?', ')'])
            && !matches!(
                bare_word(word).as_str(),
                "at" | "from"
                    | "in"
                    | "inside"
                    | "into"
                    | "on"
                    | "onto"
                    | "to"
                    | "under"
                    | "within"
            )
    };
    let after_object = changed.is_some_and(|at| at + 1 < i && words[at + 1..i].iter().all(object));
    let participle = next.ends_with("ed") || matches!(next.as_str(), "shown" | "written");
    bare(i) == "as"
        && !matches!(
            next.as_str(),
            "few"
                | "little"
                | "many"
                | "much"
                | "necessary"
                | "needed"
                | "possible"
                | "usual"
                | "well"
        )
        && !matches!(before.as_str(), "such" | "well")
        && (!after_object || participle)
}

/// Whether the change word `words[i]` is an instruction: first in its sentence, at the start
/// of a parenthesis or a quote, or after a mark, a colon or a comma, a word such as "and",
/// "then", "to" or "only", or a modal verb after "you" or "we" (`you should update`); not a
/// noun or a verb with a subject (`the change in src/x.rs`, `plans that both change
/// src/y.rs`), nor "make sure".
fn instructs(words: &[&str], i: usize) -> bool {
    let bare = |at: usize| words.get(at).map(|w| bare_word(w)).unwrap_or_default();
    if bare(i) == "make" && bare(i + 1) == "sure" {
        return false;
    }
    let Some(before) = i.checked_sub(1).map(|b| words[b]) else {
        return true;
    };
    let said = bare(i - 1);
    words[i].starts_with(['(', '[', '"', '\'', '`', '*', '\u{201c}'])
        || said.is_empty()
        || before
            .trim_end_matches(['"', '\'', '`', '*', '\u{201d}'])
            .ends_with([',', ';', ':'])
        || said.ends_with("ly")
        || INSTRUCTING.contains(&said.as_str())
        || (VERB_WORDS.contains(&said.as_str())
            && i >= 2
            && matches!(bare(i - 2).as_str(), "i" | "we" | "you"))
}

/// Whether the path in `words[i]` is in what the verb after it says something of, what reads,
/// runs or is something (#2346), not what the step changes: `scripts/evidence.py reads`,
/// `src/x.rs is`, after a preposition too (`the server in src/mcp.rs is built`); but not
/// there before a verb that says what should be (`the line in ui/x.js should …`).
fn subject(words: &[&str], i: usize) -> bool {
    let end = words[i].trim_end_matches(['"', '\'', '`', '*', '\u{201d}']);
    let after_preposition = i.checked_sub(1).is_some_and(|b| {
        matches!(
            bare_word(words[b]).as_str(),
            "at" | "for"
                | "from"
                | "in"
                | "inside"
                | "into"
                | "of"
                | "on"
                | "to"
                | "under"
                | "with"
                | "within"
        )
    });
    !end.ends_with([',', ';', ':', '.', '!', '?', ')'])
        && words.get(i + 1).is_some_and(|next| {
            let next = bare_word(next);
            let verb = SUBJECT_VERBS.contains(&next.as_str())
                || VERB_WORDS.contains(&next.as_str())
                || next.ends_with("n't");
            verb && !(after_preposition && prescribes(&next))
        })
}

/// Whether `word` (bare) is a modal verb that says what should be, not what is or may be:
/// `should`, `must`, `will`, `won't`.
fn prescribes(word: &str) -> bool {
    let stem = word.strip_suffix("n't").unwrap_or(word);
    matches!(stem, "must" | "should" | "will" | "wo" | "would")
}

/// Whether the path in `words[i]` is what the step does likewise, with "as" up to 3 words
/// before it and "does", "do" or "did" up to 3 words after it: `as X already does`, `as X and
/// Y do`, also right after what a change word changes, where [`starts_as`] doesn't apply.
fn as_does(words: &[&str], i: usize) -> bool {
    let as_before = words[i.saturating_sub(3)..i]
        .iter()
        .any(|w| bare_word(w) == "as");
    let does_after = words[i + 1..words.len().min(i + 4)]
        .iter()
        .any(|w| matches!(bare_word(w).as_str(), "does" | "do" | "did"));
    as_before && does_after
}

/// Whether `word` (bare) names where change word `verb` puts or takes something: "to" after
/// "add" (`Add … to X`), "from" after "remove" (`Remove … from X`).
fn destination(verb: &str, word: &str) -> bool {
    match word {
        "to" | "into" => matches!(
            verb,
            "add" | "append" | "insert" | "move" | "put" | "split" | "write"
        ),
        "from" => matches!(verb, "delete" | "drop" | "move" | "remove"),
        _ => false,
    }
}

/// What a sentence of a step's text says of the files after it, where it ends: what the
/// items of a list under it start as (see [`changes_named`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Says {
    /// The step changes them: `Change these files:`.
    Changes,
    /// The step reads them: `Read first:`.
    Reads,
    /// Neither: `Context:`, or a clause about something else.
    Other,
}

/// What a part of a sentence that names no file the step changes is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AsideKind {
    /// What to read: `Read first: X`, `see X`.
    Read,
    /// A clause about something else: `that X reads`, `is built with … (X)`.
    Clause,
    /// What the step doesn't change: `not X`, `don't change X`, `leave X as it is`.
    Not,
    /// What the step follows or does likewise: `as X asks`, `as X does` (#2443).
    As,
}

/// A part of a sentence that names no file the step changes, from the depth of parentheses
/// it starts at: it ends with its parenthesis, or a change word; one that starts with "as"
/// also with its comma or colon.
#[derive(Debug, Clone, Copy)]
struct Aside {
    kind: AsideKind,
    depth: usize,
}

/// The words a sentence starts with that list the paths the step fixes, each one a file it
/// changes (#2795): `Fix what you find in A, B and C`.
const FIX_WHAT_YOU_FIND_IN: &[&str] = &["fix", "what", "you", "find", "in"];

/// Whether the sentence `words` starts with [`FIX_WHAT_YOU_FIND_IN`].
fn fixes_what_is_found(words: &[&str]) -> bool {
    words.len() > FIX_WHAT_YOU_FIND_IN.len()
        && words
            .iter()
            .zip(FIX_WHAT_YOU_FIND_IN)
            .all(|(word, start)| bare_word(word) == *start)
}

/// The files the sentence `words` says the step changes, read as the lead-in of the list it
/// starts an item of says (`start`), and what it says of a list under it. See
/// [`changes_named`].
fn sentence_changes(words: &[&str], start: Says) -> (Vec<String>, Says) {
    let mut changed = Vec::new();
    let mut changing = start == Says::Changes;
    let mut aside = (start == Says::Reads).then_some(Aside {
        kind: AsideKind::Read,
        depth: 0,
    });
    // The last change word, where it is, and its depth of parentheses.
    let mut change: Option<(String, usize, usize)> = None;
    // Whether what the step changes is a clause: `Change how src/x.rs is counted`.
    let mut object = false;
    // The paths before a colon early in the sentence, or before the comma that ends the phrase
    // a sentence starts with where (`In src/x.rs, add …`), and whether that colon or comma
    // came: they count once a change word follows that applies to them (`src/x.rs: add …`).
    let mut label = (start == Says::Other).then(|| (Vec::new(), false));
    let located = words
        .first()
        .is_some_and(|word| matches!(bare_word(word).as_str(), "in" | "inside" | "within"));
    let listing = fixes_what_is_found(words);
    let mut depth = 0;
    for (i, word) in words.iter().enumerate() {
        depth += word.matches('(').count();
        let bare = bare_word(word);
        let before = i
            .checked_sub(1)
            .map(|b| bare_word(words[b]))
            .unwrap_or_default();
        // In the list of `Fix what you find in A, B and C`, a clause in one item ends with it:
        // `the pages in docs/ that link it and C` (#2795). Not after a path the clause cites,
        // which goes on with its own list: `which is generated from src/b.rs and C`.
        let next_item = listing
            && i > FIX_WHAT_YOU_FIND_IN.len()
            && (bare == "and"
                || words[i - 1]
                    .trim_end_matches(['"', '\'', '`', '*', '\u{201d}'])
                    .ends_with(','))
            && files_named(words[i - 1]).is_empty();
        if next_item
            && depth == 0
            && aside.is_some_and(|part| part.kind == AsideKind::Clause && part.depth == 0)
        {
            aside = None;
        }
        let reads = (READ_WORDS.contains(&bare.as_str()) && !(bare == "follows" && before == "as"))
            || (bare == "following"
                && words.get(i + 1).is_some_and(|w| !files_named(w).is_empty()));
        if CHANGE_WORDS.contains(&bare.as_str()) && instructs(words, i) && !negative(&before) {
            // Not after words that read or leave out what the label holds, nor to make no
            // change (#2443): `X: follow it, and add …`, `In X, make no changes`.
            let applies = aside.is_none_or(|part| part.kind == AsideKind::Clause)
                && !words
                    .get(i + 1)
                    .is_some_and(|next| negative(&bare_word(next)));
            changing = true;
            change = Some((bare, i, depth));
            aside = None;
            object = false;
            if let Some((paths, true)) = label.take()
                && applies
            {
                changed.extend(paths);
            }
        } else if OBJECT_WORDS.contains(&bare.as_str())
            && aside.is_none()
            && change.as_ref().is_some_and(|(_, at, _)| at + 1 == i)
        {
            object = true;
        } else if reads {
            aside.get_or_insert(Aside {
                kind: AsideKind::Read,
                depth,
            });
        } else if negative(&bare) || leaves_as_is(words, i) {
            aside.get_or_insert(Aside {
                kind: AsideKind::Not,
                depth,
            });
        } else if CLAUSE_WORDS.contains(&bare.as_str())
            || (VERB_WORDS.contains(&bare.as_str()) && !object)
        {
            aside.get_or_insert(Aside {
                kind: AsideKind::Clause,
                depth,
            });
        } else if starts_as(
            words,
            i,
            change
                .as_ref()
                .filter(|(_, _, at)| aside.is_none() && *at == depth)
                .map(|(_, at, _)| *at),
        ) {
            aside.get_or_insert(Aside {
                kind: AsideKind::As,
                depth,
            });
        } else if let (Some(part), Some((verb, _, at))) = (aside, &change)
            && part.kind != AsideKind::Not
            && *at == depth
            && destination(verb, &bare)
        {
            aside = None;
        }
        if aside.is_none() && (changing || matches!(label, Some((_, false)))) {
            let paths = files_named(word);
            let counted = !paths.is_empty()
                && before != "by"
                && !as_does(words, i)
                && (object || !subject(words, i));
            if counted {
                match &mut label {
                    Some((held, _)) => held.extend(paths),
                    None => changed.extend(paths),
                }
            }
        }
        if let Some((_, closed)) = &mut label
            && (word.ends_with(':') || (located && word.ends_with(',')))
        {
            *closed = true;
        }
        depth = depth.saturating_sub(word.matches(')').count());
        if aside.is_some_and(|part| depth < part.depth) {
            aside = None;
        }
        // An "as" clause ends with its colon, or its comma but in a list of what it cites:
        // `as X does, e.g. Y`, but `as X, Y and Z ask`.
        let end = word.trim_end_matches(['"', '\'', '`', '*', '\u{201d}']);
        let listed = || words.get(i + 1).is_some_and(|w| !files_named(w).is_empty());
        if aside.is_some_and(|part| part.kind == AsideKind::As)
            && (end.ends_with(':') || (end.ends_with(',') && !listed()))
        {
            aside = None;
        }
    }
    let says = match aside {
        Some(Aside {
            kind: AsideKind::Read,
            ..
        }) => Says::Reads,
        Some(_) => Says::Other,
        None if changing => Says::Changes,
        None => Says::Other,
    };
    (changed, says)
}

/// A sentence that ends with a colon above a list, as the list's items read it.
#[derive(Debug, Clone)]
struct Lead {
    says: Says,
    /// The sentence, after its own list's lead-in where it starts an item of one.
    text: String,
}

/// A sentence of a step's text being read (see [`changes_named`]).
#[derive(Debug, Default)]
struct Open<'a> {
    words: Vec<&'a str>,
    /// The lead-in of the list it starts an item of.
    lead: Option<Lead>,
}

impl Open<'_> {
    /// Ends the sentence: adds the files it says the step changes to `found`, each with the
    /// sentence, after its list's lead-in where that says the step changes them, and gives
    /// what it says of a list under it.
    fn close(&mut self, found: &mut BTreeMap<String, String>) -> Option<Lead> {
        let lead = self.lead.take();
        if self.words.is_empty() {
            return None;
        }
        let start = lead.as_ref().map_or(Says::Other, |lead| lead.says);
        let (changed, says) = sentence_changes(&self.words, start);
        let sentence = self.words.join(" ");
        self.words.clear();
        let text = match lead {
            Some(lead) if lead.says == Says::Changes => format!("{} {sentence}", lead.text),
            _ => sentence,
        };
        for file in changed {
            found.entry(file).or_insert_with(|| text.clone());
        }
        Some(Lead { says, text })
    }
}

/// The files `text` says a step changes (see [`files_named`]), each with the sentence that
/// says so, the first where several do (#2346).
///
/// A path counts only in a sentence that says the step changes it:
/// - after a change word given as an instruction: `Change X`, `Add … to X`, `Edit X`,
///   `Remove … from X`, `Create X`, `then fix X`, but not `the change in X`;
/// - before a colon that starts a sentence with one: `src/x.rs: add …`, and before the comma
///   that ends the phrase a sentence starts with where: `In src/x.rs, add …`, where that
///   change word applies to it: not after words that read it or leave it out (`X: follow it,
///   and add …`), nor to make no change (`In X, make no changes`, #2443);
/// - in the list under a line that ends such a sentence with a colon: `Change these files:`;
/// - in the list of a sentence that starts `Fix what you find in`, each path its items name,
///   separated by commas and "and", even after a clause in an item before it: `Fix what you
///   find in X, the pages in docs/ that link it and Y` (#2795).
///
/// Not where the sentence says the step doesn't change it, cites it as context or cause, or
/// names it as what reads or runs something:
/// - in a clause such as `that X reads`, `because …`, `is built with … (X)`, `not X`, `don't
///   change X`, `never touch X`, `avoid changing X`, `leave X as it is` or `keep X unchanged`
///   (#2443), to the end of the sentence, of the parenthesis it starts in, or a change word; a
///   clause after what a change word adds or removes ends where that goes: `Add each test
///   that … to X`;
/// - before a verb such as `reads` or `is` (`X reads`), also after a preposition (`the server
///   in X is built`) unless the verb says what should be (`the line in X should …`), and
///   after `by` (`used by X`);
/// - after "Read first", "Follow" or "see" in the same way, and in the list under a line such
///   as "Read first:" (#1171);
/// - in a clause that starts with "as", also to its comma or colon: `as X does`, `as X asks`,
///   `as described in X` (#2443), but not `as well as X`, `such as X`, nor an "as" right
///   after what a change word changes, which names what it becomes: `Add the fixture as X`;
/// - between an "as" a few words before it and a "does", "do" or "did" a few words after it,
///   after what a change word changes too: `Add retries as X already does`, `Add tests as X
///   and Y do`.
///
/// A sentence goes on over a line break, but not into a list item or a heading, nor past a
/// blank line.
pub fn changes_named(text: &str) -> BTreeMap<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = BTreeMap::new();
    let mut open = Open::default();
    // The lead-ins of the lists being read, innermost last, each with the indentation of the
    // item it ends, whose own items are deeper (none for a paragraph's).
    let mut leads: Vec<(Option<usize>, Lead)> = Vec::new();
    // The indentation of the list item being read.
    let mut item_at: Option<usize> = None;
    for (n, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            open.close(&mut found);
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let (item, heading) = (list_item(line), heading(line));
        if item || heading || (item_at.is_some() && indent == 0) {
            open.close(&mut found);
        }
        if item {
            while leads
                .last()
                .is_some_and(|(above, _)| above.is_some_and(|above| above >= indent))
            {
                leads.pop();
            }
            open.lead = leads.last().map(|(_, lead)| lead.clone());
            item_at = Some(indent);
        } else if indent == 0 {
            leads.clear();
            item_at = None;
        }
        let mut words = line.split_whitespace().peekable();
        if item {
            words.next_if(|word| item_mark(word));
        }
        for word in words {
            open.words.push(word);
            if ends_sentence(word) {
                open.close(&mut found);
            }
        }
        let leads_list = line.trim_end().ends_with(':')
            && lines[n + 1..]
                .iter()
                .find(|l| !l.trim().is_empty())
                .is_some_and(|l| list_item(l));
        if leads_list && let Some(lead) = open.close(&mut found) {
            leads.push((item_at, lead));
        } else if heading {
            open.close(&mut found);
        }
    }
    open.close(&mut found);
    found
}

/// The files `text` says a step changes: those of [`changes_named`].
pub fn files_changed(text: &str) -> BTreeSet<String> {
    changes_named(text).into_keys().collect()
}

/// The files a plan's steps change: for a step with a commit or a pull request, the files
/// they change, else the files its text says it changes (see [`changes_named`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanFiles {
    pub files: BTreeSet<String>,
    /// Those a commit or a pull request's diff changes, not guessed from a step's text.
    pub sure: BTreeSet<String>,
    /// Those the text of a step without a commit or a pull request names, or of one that runs
    /// again after its commit, or may once a sign-off is answered (#4172): a step may still
    /// change them, whatever its plan's pull requests change (#1582).
    pub named: BTreeSet<String>,
    /// For each of [`Self::named`] guessed from a step's text, the step and the sentence that
    /// says the step changes it, the first in the order of the steps: what made the guess
    /// (#2346).
    pub sentences: BTreeMap<String, Sentence>,
}

impl PlanFiles {
    /// Files guessed from steps' text.
    pub fn guessed<S: Into<String>>(files: impl IntoIterator<Item = S>) -> Self {
        let mut guessed = Self::default();
        guessed.add_named(files.into_iter().map(|file| (file.into(), None)));
        guessed
    }

    /// Adds files a step's text names, each with the sentence that says the step changes it.
    fn add_named(&mut self, files: impl IntoIterator<Item = (String, Option<Sentence>)>) {
        for (file, sentence) in files {
            self.files.insert(file.clone());
            self.named.insert(file.clone());
            if let Some(sentence) = sentence {
                self.sentences.entry(file).or_insert(sentence);
            }
        }
        self.fold_bare_names();
    }

    /// Adds the files the text of `step` says it changes (see [`changes_named`]).
    pub fn add_step(&mut self, step: &Step) {
        let named = changes_named(&step.prompt).into_iter().map(|(file, text)| {
            let step = step.id.clone();
            (file, Some(Sentence { step, text }))
        });
        self.add_named(named);
    }

    /// The step and the sentence of its text that say the plan changes `file`, or the file a
    /// path or a name of it stands for (see [`same_file`]), if a step's text says so (#2346).
    pub fn sentence(&self, file: &str) -> Option<&Sentence> {
        self.sentences.get(file).or_else(|| {
            self.sentences
                .iter()
                .find(|(named, _)| same_file(named, file))
                .map(|(_, sentence)| sentence)
        })
    }

    /// [`Self::sentence`] of `file`, unless a commit or a pull request's diff changes it: what
    /// made the guess that the plan changes it, where only a step's text says so (#2346).
    fn guessed_by(&self, file: &str) -> Option<&Sentence> {
        if self.sure.iter().any(|sure| same_file(sure, file)) {
            return None;
        }
        self.sentence(file)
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
            if let Some(sentence) = self.sentences.remove(&name) {
                for path in &paths {
                    self.sentences
                        .entry(path.clone())
                        .or_insert_with(|| sentence.clone());
                }
            }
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
            sentences: self
                .sentences
                .iter()
                .filter(|(file, _)| !left_out(file))
                .map(|(file, sentence)| (file.clone(), sentence.clone()))
                .collect(),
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
            sentences: self.sentences.clone(),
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

/// What the steps of a running plan changed, once they have a commit.
#[derive(Debug, Clone, Default)]
pub struct StepChanges {
    pub files: ChangedFiles,
    /// The commit each made, by step: another once it runs again (#5226).
    pub commits: BTreeMap<String, String>,
}

impl StepChanges {
    /// Takes what `step`, which ended as `state`, changed: whether its files are others now.
    pub fn take(&mut self, step: &str, state: &StepState) -> bool {
        let Some(files) = step_changed_files(state) else {
            return false;
        };
        if let StepState::Done {
            evidence: Some(evidence),
            ..
        } = state
            && let Some(commit) = evidence.git.as_ref().and_then(|git| git.commit.clone())
        {
            self.commits.insert(step.to_owned(), commit);
        }
        self.files.insert(step.to_owned(), files.clone()) != Some(files)
    }

    /// The change `step` made, if it made one: its commit, or the step where that isn't known.
    pub fn change(&self, step: &str) -> Option<String> {
        self.files.get(step)?;
        let commit = self.commits.get(step).cloned();
        Some(commit.unwrap_or_else(|| step.to_owned()))
    }
}

/// The files the steps of `plan` change: `changed` (by step) in place of what a step's text
/// says it changes, once a step has a commit or a pull request (see [`changes_named`]).
pub fn plan_files(plan: &Plan, changed: &ChangedFiles) -> PlanFiles {
    let mut files = PlanFiles::default();
    for step in &plan.steps {
        match changed.get(&step.id) {
            Some(real) => files.add_sure(real),
            None => files.add_step(step),
        }
    }
    files
}

/// Whether two file paths name the same file: the same path, or a bare name and a path that
/// ends with it.
pub(super) fn same_file(a: &str, b: &str) -> bool {
    a == b || a.ends_with(&format!("/{b}")) || b.ends_with(&format!("/{a}"))
}

/// What made the guesses that the steps of plan `plan` (none for the plan whose overlaps are
/// found), which change `files`, change those of `both` (#2346): one for each sentence, with
/// the files of `both` it names, and none for a file a commit or a diff changes.
fn guesses(both: &[String], files: &PlanFiles, plan: Option<u64>) -> Vec<Guess> {
    let mut found: Vec<Guess> = Vec::new();
    for file in both {
        let Some(said) = files.guessed_by(file) else {
            continue;
        };
        match found
            .iter_mut()
            .find(|guess| guess.step == said.step && guess.sentence == said.text)
        {
            Some(guess) => guess.files.push(file.clone()),
            None => found.push(Guess {
                plan,
                step: said.step.clone(),
                sentence: said.text.clone(),
                files: vec![file.clone()],
            }),
        }
    }
    found
}

/// "Shares 2 files with": the start of an overlap's warning, which names none of them: its
/// details list them (#2739).
fn shares(files: &[String]) -> String {
    match files.len() {
        1 => "Shares 1 file with".to_owned(),
        n => format!("Shares {n} files with"),
    }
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
        // A wait names them even once nothing left of the plan may change files.
        left: None,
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

/// The files an open pull request changes that a plan changes too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullDiff {
    pub pull: u64,
    pub files: Vec<String>,
}

/// A running plan's pull request that merged or closed (#5226).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndedPull {
    pub pull: u64,
    /// The shared files it changed: every one it may have, if `unknown`.
    pub files: Vec<String>,
    /// The changes of its plan's steps it took along (see [`StepChanges::change`]): a later one
    /// to the same file isn't among them.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub changes: BTreeSet<String>,
    /// Which files it changed was never known (see [`Overlap::opened`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unknown: bool,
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
    /// The repository of the pull requests it names (see [`repo_key`]): another's may have the
    /// same number (#5226).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// What each of the running plan's open pull requests changes of `files`, so that one that
    /// ends takes only its own along (#5226): nothing, for one known to change none of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diffs: Vec<PullDiff>,
    /// The pull requests the running plan opened since the overlap was found: each may change
    /// any of `files` (#5226).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opened: Vec<u64>,
    /// Those of the running plan's pull requests that merged or closed since: its commits still
    /// name the files they changed (#5226).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub over: Vec<EndedPull>,
    /// Whether the plan can wait for the running plan's pull requests, as they are in the
    /// plans' tracker repository, also where `pulls` names none yet (#5226).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waitable: bool,
    /// What the warning says, on one short line: who it shares how many files with, "Shares 2
    /// files with plan 7 (Parser)", without the files, which [`Self::problem`]'s details list
    /// (#2739).
    pub message: String,
    /// What made the guesses that this plan, or the running plan, changes `files` (#2346):
    /// this plan's first. None for a file a side changes for sure, nor from an open pull
    /// request's side.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guesses: Vec<Guess>,
    /// The `wait:` line **Run after it** adds; none when the plan can't wait for it (a pull
    /// request outside the plans' tracker repository).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<Wait>,
}

impl Overlap {
    /// The plan check's warning, with **Run after it** when the plan can wait for it; when it
    /// comes only from the running plan's [`Self::pulls`], **Wait for #N** for each of them
    /// first, then **Run after plan N**. Its details list the shared files, which its message
    /// only counts (#2739).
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
            details: self.files.clone(),
            message: self.message.clone(),
            fixes,
        }
    }

    /// The open pull requests it names.
    pub fn pull_numbers(&self) -> BTreeSet<u64> {
        let mut named = self.touching();
        named.extend(&self.opened);
        named
    }

    /// Those of them known to change a shared file.
    fn touching(&self) -> BTreeSet<u64> {
        let named = self.pull.iter().chain(&self.pulls).copied();
        let touching = self.diffs.iter().filter(|d| !d.files.is_empty());
        named.chain(touching.map(|d| d.pull)).collect()
    }

    /// [`Self::touching`], each with the shared files it changes: any of them, where an
    /// overlap kept by an earlier version doesn't say.
    fn open_pulls(&self) -> Vec<OpenPull> {
        let pull = |number| {
            let diff = self.diffs.iter().find(|d| d.pull == number);
            let files = diff.map_or(&self.files, |d| &d.files);
            OpenPull {
                number,
                title: String::new(),
                files: files.iter().cloned().collect(),
            }
        };
        self.touching().into_iter().map(pull).collect()
    }

    /// The waits for each of [`Self::pulls`].
    fn pull_waits(&self) -> impl Iterator<Item = Wait> + '_ {
        self.pulls
            .iter()
            .map(|number| Wait::Issue(NamedIssue::Local(*number)))
    }

    /// Its warning when `docs` of its files are shared docs, which make no wait (#2034): "Shares
    /// 2 files with plan 7 (Parser), 1 of them a shared doc, which makes no wait".
    pub fn naming(&self, docs: &[String]) -> String {
        match docs.len() {
            0 => self.message.clone(),
            1 => format!(
                "{}, 1 of them a shared doc, which makes no wait",
                self.message
            ),
            n => format!(
                "{}, {n} of them shared docs, which make no wait",
                self.message
            ),
        }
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

    /// [`Self::guesses`] about `files` alone, each with those of them it names (#2346).
    pub fn guesses_for(&self, files: &[String]) -> Vec<Guess> {
        self.guesses
            .iter()
            .filter_map(|guess| {
                let named: Vec<String> = guess
                    .files
                    .iter()
                    .filter(|file| files.contains(file))
                    .cloned()
                    .collect();
                (!named.is_empty()).then(|| Guess {
                    files: named,
                    ..guess.clone()
                })
            })
            .collect()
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
/// the plan can wait for them rather than the whole plan (#1582). A running plan whose pull
/// requests have merged and none of whose steps left may change files overlaps with none
/// (#4172).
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
        if waits.contains(&wait) || plan.left.is_some() {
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
        let diff = |pull: &&OpenPull| PullDiff {
            pull: pull.number,
            files: (pull.files.iter())
                .filter(|other| files.files.iter().any(|mine| same_file(mine, other)))
                .cloned()
                .collect(),
        };
        let diffs: Vec<PullDiff> = open.iter().map(diff).collect();
        let from: Vec<&OpenPull> = open.into_iter().filter(|p| touches(&p.files)).collect();
        // Waiting for those pull requests too settles it when its steps' text names none of
        // the files, nor a commit outside them changed one.
        let settled: Vec<&OpenPull> = waited.iter().chain(&from).copied().collect();
        let only_pulls = pulls_waitable && !touches(&plan.files.without(&settled).files);
        let what = match from.first() {
            Some(pull) => format!("open pull request #{}", pull.number),
            None => plan.title.clone(),
        };
        let mut guessed = guesses(&both, files, None);
        guessed.extend(guesses(&both, &touched, Some(plan.plan)));
        found.push(Overlap {
            message: format!("{} plan {} ({what})", shares(&both), plan.plan),
            files: both,
            sure,
            plan: Some(plan.plan),
            pull: from.first().map(|p| p.number),
            pulls: if only_pulls {
                from.iter().map(|p| p.number).collect()
            } else {
                Vec::new()
            },
            repo: None,
            diffs,
            opened: Vec::new(),
            over: Vec::new(),
            waitable: pulls_waitable,
            guesses: guessed,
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
                "{} open pull request #{} ({})",
                shares(&both),
                pull.number,
                pull.title
            ),
            guesses: guesses(&both, files, None),
            files: both,
            sure,
            plan: None,
            pull: Some(pull.number),
            pulls: Vec::new(),
            repo: None,
            diffs: Vec::new(),
            opened: Vec::new(),
            over: Vec::new(),
            waitable: false,
            wait: pulls_waitable.then_some(Wait::Issue(NamedIssue::Local(pull.number))),
        });
    }
    found.sort_by_key(|o| std::cmp::Reverse(o.sure.values().max().copied().unwrap_or(0)));
    found
}

/// What is known to have ended of what a plan's overlaps name (#5226).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ended {
    /// The plans whose run ended.
    pub plans: BTreeSet<u64>,
    /// The pull requests of running plans that merged or closed, each after its plan.
    pub plan_pulls: BTreeSet<(u64, u64)>,
    /// The pull requests that merged or closed, whoever opened them, each after its repository
    /// (see [`repo_key`]).
    pub pulls: BTreeSet<(String, u64)>,
    /// The pull requests known to be open now, each after its repository: one of them that
    /// merged or closed before was opened again. What a step that ended last said isn't enough.
    pub open: BTreeSet<(String, u64)>,
    /// The running plans one of whose steps ended: it may still change files no more.
    pub stepped: BTreeSet<u64>,
}

/// What a running plan still ships (#5226).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ships {
    /// Its open pull requests, each after its repository (see [`repo_key`]), if that is known.
    pub open: BTreeSet<(Option<String>, u64)>,
    /// A pull request step of it hasn't ended.
    pub coming: bool,
    /// The files each change of its steps (see [`StepChanges::change`]) is to.
    pub changes: BTreeMap<String, BTreeSet<String>>,
    /// Which of those each of its pull requests takes along, open or not.
    pub takes: BTreeMap<(Option<String>, u64), BTreeSet<String>>,
}

/// The repository `slug` on `host`, as [`Overlap::repo`] and [`Ended::pulls`] name it.
pub fn repo_key(host: &str, slug: &str) -> String {
    format!("{host}/{slug}").to_lowercase()
}

/// What is left of `recorded`, the overlaps found for a plan that changes `mine`, now that what
/// `ended` names has (#5226). One with a plan that still runs outlives that plan's pull request
/// while another that is open changes a shared file, the plan ships more, as `ships` says, or its
/// steps left may still change one, as `running` (the plans running here) says: with the files
/// those change alone, also as one of those steps ends later. While a pull request it opened
/// since the overlap was found is open, which may change any of the files, it keeps them all.
/// A pull request that ended settles the changes it took along, not a later one to the same
/// file, and none once it is open again. What isn't known to have ended stays.
pub fn still_overlapping(
    recorded: &[Overlap],
    ended: &Ended,
    mine: &PlanFiles,
    running: &[Running],
    ships: impl Fn(u64) -> Ships,
) -> Vec<Overlap> {
    let still = |overlap: &Overlap| -> Option<Overlap> {
        let same = || Some(overlap.clone());
        let gone = |number: u64| {
            let repo = overlap.repo.as_ref();
            repo.is_some_and(|repo| ended.pulls.contains(&(repo.clone(), number)))
        };
        let reopened = |number: u64| {
            let repo = overlap.repo.as_ref();
            !gone(number) && repo.is_some_and(|repo| ended.open.contains(&(repo.clone(), number)))
        };
        let Some(plan) = overlap.plan else {
            return if overlap.pull.is_some_and(gone) {
                None
            } else {
                same()
            };
        };
        if ended.plans.contains(&plan) {
            return None;
        }
        let Some(theirs) = running.iter().find(|r| r.plan == plan) else {
            return same();
        };
        if theirs.left.is_some() {
            return None;
        }
        let Ships {
            open: shipping,
            coming,
            changes,
            takes,
        } = ships(plan);
        let here = |repo: &Option<String>| repo.is_none() || *repo == overlap.repo;
        let took = |number: u64| -> BTreeSet<String> {
            (takes.iter())
                .filter(|((repo, n), _)| here(repo) && *n == number)
                .flat_map(|(_, taken)| taken.iter().cloned())
                .collect()
        };
        let mut now = overlap.clone();
        let (again, over): (Vec<EndedPull>, Vec<EndedPull>) =
            (now.over.into_iter()).partition(|ended_before| reopened(ended_before.pull));
        now.over = over;
        for pull in &again {
            for file in &pull.files {
                if !now.files.contains(file) {
                    now.files.push(file.clone());
                }
            }
            if pull.unknown {
                now.opened.push(pull.pull);
            } else {
                now.diffs.push(PullDiff {
                    pull: pull.pull,
                    files: pull.files.clone(),
                });
            }
        }
        let (ends, open): (Vec<OpenPull>, Vec<OpenPull>) =
            (now.open_pulls().into_iter()).partition(|pull| gone(pull.number));
        let (closed, opened): (Vec<u64>, Vec<u64>) =
            (now.opened.into_iter()).partition(|number| gone(*number));
        now.opened = opened;
        let over = |pull, files, unknown| EndedPull {
            pull,
            files,
            changes: took(pull),
            unknown,
        };
        for pull in &ends {
            let files = pull.files.iter().cloned().collect();
            now.over.push(over(pull.number, files, false));
        }
        for number in &closed {
            now.over.push(over(*number, now.files.clone(), true));
        }
        let (ended_diffs, diffs): (Vec<PullDiff>, Vec<PullDiff>) =
            (now.diffs.into_iter()).partition(|d| gone(d.pull));
        now.diffs = diffs;
        for diff in ended_diffs.iter().filter(|d| d.files.is_empty()) {
            now.over.push(over(diff.pull, Vec::new(), false));
        }
        // One may have been opened and have ended since.
        for (_, number) in takes.keys().filter(|(repo, n)| here(repo) && gone(*n)) {
            if !now.over.iter().any(|d| d.pull == *number) {
                now.over.push(over(*number, now.files.clone(), true));
            }
        }
        let shipping: Vec<_> = (shipping.iter())
            .filter(|(repo, number)| {
                !(here(repo) && (gone(*number) || now.over.iter().any(|d| d.pull == *number)))
            })
            .collect();
        let more = coming || !shipping.is_empty();
        // One whose repository isn't known can't be asked about: it counts while its step says
        // it is open.
        let mut unplaced = false;
        for (repo, number) in shipping.iter().filter(|(repo, _)| here(repo)) {
            let named = open.iter().any(|pull| pull.number == *number)
                || now.diffs.iter().any(|d| d.pull == *number)
                || now.opened.contains(number);
            if !named && repo.is_some() {
                now.opened.push(*number);
            }
            unplaced |= !named && repo.is_none();
        }
        let step_ended =
            ended.stepped.contains(&plan) && !(overlap.over.is_empty() && overlap.diffs.is_empty());
        if ends.is_empty() && closed.is_empty() && again.is_empty() && !step_ended {
            // One found before the plan opened its pull request names none.
            let shipped = (theirs.pulls.iter()).any(|n| ended.plan_pulls.contains(&(plan, *n)));
            if more || !open.is_empty() || !shipped {
                return Some(now);
            }
        }
        if unplaced || !now.opened.is_empty() {
            if now.over.is_empty() && again.is_empty() {
                return Some(now);
            }
            let what = match open.first() {
                Some(pull) => format!("open pull request #{}", pull.number),
                None => theirs.title.clone(),
            };
            return Some(Overlap {
                message: format!("{} plan {plan} ({what})", shares(&now.files)),
                pull: open.first().map(|pull| pull.number),
                pulls: Vec::new(),
                waitable: now.waitable || !now.pulls.is_empty(),
                ..now
            });
        }
        // Of the shared files, this plan may change some only in its own pull requests' diffs,
        // which `mine` doesn't have.
        let mut mine = mine.clone();
        let own: Vec<String> = (now.files.iter())
            .filter(|file| !mine.files.iter().any(|m| same_file(m, file)))
            .cloned()
            .collect();
        mine.add_sure(&own);
        let mine = mine.without_files(|m| !now.files.iter().any(|file| same_file(m, file)));
        // What its steps left may change, and, while it ships more, its commits that no pull
        // request that ended took along.
        let mut files = theirs.to_change.clone();
        if more {
            // A change that only pull requests of other repositories take along isn't to this
            // one's file.
            let elsewhere = |change: &String| {
                let with = || takes.iter().filter(|(_, taken)| taken.contains(change));
                with().next().is_some() && with().all(|((repo, _), _)| !here(repo))
            };
            let shipped = |file: &&String| {
                let with_it = || now.over.iter().filter(|d| d.files.contains(file));
                let mut made = (changes.iter())
                    .filter(|(change, files)| files.contains(*file) && !elsewhere(change));
                with_it().next().is_some()
                    && made.all(|(change, _)| with_it().any(|d| d.changes.contains(change)))
            };
            files.add_sure(theirs.files.sure.iter().filter(|file| !shipped(file)));
        }
        let left = Running {
            files,
            pulls: open.iter().map(|pull| pull.number).collect(),
            ..theirs.clone()
        };
        let waitable = now.waitable || !now.pulls.is_empty();
        let left = overlaps(&mine, &[], &[left], &open, waitable).pop()?;
        let same_left = left.files == now.files && left.pulls == now.pulls;
        if now.over.is_empty() && again.is_empty() && same_left {
            return Some(now);
        }
        Some(Overlap {
            repo: now.repo,
            diffs: now.diffs,
            over: now.over,
            ..left
        })
    };
    recorded.iter().filter_map(still).collect()
}

/// The pull requests of `repo` (see [`repo_key`]) that `overlaps` name, but those `followed`,
/// whose end a step that runs here tells (#5226).
pub fn unfollowed_pulls(
    overlaps: &[Overlap],
    repo: &str,
    followed: &BTreeSet<u64>,
) -> BTreeSet<u64> {
    overlaps
        .iter()
        .filter(|overlap| overlap.repo.as_deref() == Some(repo))
        .flat_map(Overlap::pull_numbers)
        .filter(|number| !followed.contains(number))
        .collect()
}

/// The pull requests of `repo` that `overlaps` outlived, but those `followed`: one that closed
/// may be opened again (#5226).
pub fn outlived_pulls(overlaps: &[Overlap], repo: &str, followed: &BTreeSet<u64>) -> BTreeSet<u64> {
    (overlaps.iter())
        .filter(|overlap| overlap.repo.as_deref() == Some(repo))
        .flat_map(|overlap| overlap.over.iter().map(|ended| ended.pull))
        .filter(|number| !followed.contains(number))
        .collect()
}

/// Whether what GitHub said of a pull request (`seen`, an error when it couldn't be asked) says
/// that it merged or closed: one it couldn't say isn't known to have (#5226).
pub fn pull_over(seen: &Result<Option<IssueSeen>>) -> bool {
    matches!(seen, Ok(Some(seen)) if seen.pull_request && !seen.open)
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

    /// Issue #2529: `supersedes:` names the pull requests a plan takes over, `#N` or
    /// `owner/repo#N`, separated by commas or spaces, over one line or several; the plan keeps
    /// them, also as saved. The plan check refuses a line that names none, an entry written
    /// otherwise (a bare number, a repository without its number), one given twice (whatever
    /// the repository's case) and one the plan waits for, whichever line comes first: that
    /// wait would never end.
    #[test]
    fn supersedes_lines_name_the_pull_requests_a_plan_takes_over_and_refuse_bad_ones() {
        let plan = Plan::parse(
            "supersedes: #2502, Acme/App#2506\nsupersedes: other/lib#9 #3\nwait: #4\na @w:f Do",
        )
        .unwrap();
        assert_eq!(
            plan.supersedes,
            [
                NamedIssue::Local(2502),
                NamedIssue::Qualified {
                    repo: "Acme/App".into(),
                    number: 2506,
                },
                NamedIssue::Qualified {
                    repo: "other/lib".into(),
                    number: 9,
                },
                NamedIssue::Local(3),
            ]
        );
        assert!(plan.supersedes_pull("acme/app", 2502));
        assert!(plan.supersedes_pull("acme/app", 2506));
        assert!(!plan.supersedes_pull("other/lib", 2506));
        assert!(plan.supersedes_pull("other/lib", 9));
        assert!(!plan.supersedes_pull("acme/app", 9));
        let saved: Plan = serde_json::from_str(&serde_json::to_string(&plan).unwrap()).unwrap();
        assert_eq!(saved.supersedes, plan.supersedes);
        assert!(Plan::parse("a @w:f Do").unwrap().supersedes.is_empty());

        for (text, said) in [
            (
                "supersedes:\na @w:f Do",
                "line 1: supersedes: needs the pull requests the plan takes over",
            ),
            (
                "supersedes: 2502\na @w:f Do",
                "line 1: supersedes: takes pull requests as #N or owner/repo#N, got \"2502\"",
            ),
            ("supersedes: #12, acme/app\na @w:f Do", "got \"acme/app\""),
            ("supersedes: #+5\na @w:f Do", "got \"#+5\""),
            ("supersedes: #0\na @w:f Do", "got \"#0\""),
            ("supersedes: dependabot\na @w:f Do", "got \"dependabot\""),
            (
                "supersedes: #12, #12\na @w:f Do",
                "line 1: supersedes: #12 is given twice",
            ),
            (
                "supersedes: acme/app#7\nsupersedes: Acme/App#7\na @w:f Do",
                "line 2: supersedes: Acme/App#7 is given twice",
            ),
            (
                "wait: #2502\nsupersedes: #2502\na @w:f Do",
                "line 2: wait: #2502 waits for a pull request the plan supersedes",
            ),
            (
                "supersedes: acme/app#7\nwait: acme/app#7\na @w:f Do",
                "line 2: wait: acme/app#7 waits for a pull request the plan supersedes",
            ),
        ] {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(said), "{text:?}: {err}");
        }
    }

    /// Issue #2529: once the plans' tracker repository and its steps' folders' repository are
    /// known, a wait for a pull request the plan supersedes is refused however each is
    /// written: a bare `#N` wait is in the tracker repository, a bare `#N` superseded one in
    /// the work repository. The same number in another repository isn't refused.
    #[test]
    fn the_wait_check_refuses_a_superseded_pull_request_written_bare_on_one_side() {
        let refused = |text: &str, tracker: &str, work: Option<&str>| {
            let plan = Plan::parse(text).unwrap();
            check_superseded(&plan.waits, &plan.supersedes, Some(tracker), work)
        };
        for text in [
            "supersedes: acme/app#7\nwait: #7\na @w:f Do",
            "wait: Acme/App#7\nsupersedes: #7\na @w:f Do",
        ] {
            let errors = refused(text, "acme/app", Some("acme/app"));
            assert_eq!(errors.len(), 1, "{text:?}: {errors:#?}");
            assert!(
                errors[0].contains("waits for a pull request the plan supersedes"),
                "{}",
                errors[0]
            );
        }
        for (text, work) in [
            (
                "supersedes: other/lib#7\nwait: #7\na @w:f Do",
                Some("other/lib"),
            ),
            (
                "wait: acme/app#7\nsupersedes: #7\na @w:f Do",
                Some("other/lib"),
            ),
            ("wait: acme/app#7\nsupersedes: #7\na @w:f Do", None),
            (
                "supersedes: acme/app#8\nwait: #7\na @w:f Do",
                Some("acme/app"),
            ),
        ] {
            assert_eq!(
                refused(text, "acme/app", work),
                Vec::<String>::new(),
                "{text:?}"
            );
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
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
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
                    why: None,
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
            "a @w:f Change ui/app.js and src/plan.rs\nb @w:f Then change docs/x.md and plan.rs",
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
                "Shares 1 file with plan 175 (open pull request #1082)",
                "Shares 1 file with open pull request #1090 (Docs)",
                "Shares 1 file with plan 176 (Parser)",
            ]
        );
        // The warnings name no file: their details list them (#2739).
        let details: Vec<Vec<String>> = found.iter().map(|o| o.problem().details).collect();
        assert_eq!(details, [["ui/app.js"], ["docs/x.md"], ["src/plan.rs"]]);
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
            "Shares 1 file with plan 698 (Repository links)"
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
            "Shares 2 files with plan 698 (open pull request #7)"
        );
        assert_eq!(found[0].problem().details, ["src/x.rs", "src/y.rs"]);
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
        let mut guessed = PlanFiles::guessed(["docs/notes.md", "ui/app.css"]);
        let said = |step: &str, text: &str| Sentence {
            step: step.into(),
            text: text.into(),
        };
        guessed.sentences = BTreeMap::from([
            (
                "docs/notes.md".to_owned(),
                said("b", "Follow docs/ux-guidelines.md and write docs/notes.md"),
            ),
            ("ui/app.css".to_owned(), said("a", "Change ui/app.css.")),
        ]);
        assert_eq!(plan_files(&plan, &ChangedFiles::new()), guessed);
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
    fn fix_what_you_find_in_names_each_path_it_lists_as_one_the_step_changes() {
        let changed = |text: &str| files_changed(text).into_iter().collect::<Vec<_>>();
        // Plan 2332's review step (#2795): the words that aren't paths add nothing.
        let fix = "Fix what you find in docs/trust.md, README.md, the pages in docs/ that link \
                   it and .proofkin/plan-conventions.md.";
        let all = [
            ".proofkin/plan-conventions.md",
            "README.md",
            "docs/trust.md",
        ];
        assert_eq!(changed(fix), all);
        // Only the paths it lists: not one it says not to change, nor one a clause cites.
        assert_eq!(
            changed(
                "Fix what you find in docs/a.md, which src/b.rs reads, and README.md, and don't \
                 change src/c.rs."
            ),
            ["README.md", "docs/a.md"]
        );
        // Nor the paths a clause cites in a list of its own.
        assert_eq!(
            changed(
                "Fix what you find in docs/a.md, which is generated from src/b.rs and \
                 .proofkin/plan-conventions.md."
            ),
            ["docs/a.md"]
        );
        assert_eq!(
            changed(
                "Fix what you find in docs/a.md, which is generated from src/b.rs, src/c.rs \
                 and .proofkin/plan-conventions.md."
            ),
            ["docs/a.md"]
        );
        // A "Read first:" sentence after it still adds nothing.
        assert_eq!(
            changed(&format!(
                "{fix} Read first: docs/ux-guidelines.md, src/plan.rs and tests/ui.rs."
            )),
            all
        );
    }

    /// Running plan `plan` (`title`), whose steps are `text`.
    fn running_text(plan: u64, title: &str, text: &str) -> Running {
        let files = plan_files(&Plan::parse(text).unwrap(), &ChangedFiles::new());
        Running {
            plan,
            title: title.into(),
            to_change: files.clone(),
            files,
            ..Running::default()
        }
    }

    /// Issue #5226: an overlap with a plan that still runs outlives one of its pull requests only
    /// for what is left: another of them that changes the files, more it ships, or a step whose
    /// text still names one, and only with the files those change. One that names nothing that
    /// ended stays as it is.
    #[test]
    fn an_overlap_outlives_a_pull_request_only_for_what_is_left() {
        let mine = PlanFiles::guessed(["src/x.rs", "src/y.rs"]);
        let changes = |number, file: &str| OpenPull {
            number,
            title: format!("Change {number}"),
            files: BTreeSet::from([file.to_owned()]),
        };
        let pull = |number| changes(number, "src/x.rs");
        let repo = || repo_key("github.com", "acme/app");
        let ended = Ended {
            plan_pulls: BTreeSet::from([(7, 5)]),
            pulls: BTreeSet::from([(repo(), 5)]),
            ..Ended::default()
        };
        let waitable = std::cell::Cell::new(true);
        let left = |theirs: &Running, pulls: &[OpenPull], more: bool| {
            let theirs = std::slice::from_ref(theirs);
            let mut found = overlaps(&mine, &[], theirs, pulls, waitable.get());
            assert_eq!(found.len(), 1);
            found[0].repo = found[0].pull.map(|_| repo());
            let ships = |_| Ships {
                coming: more,
                ..Ships::default()
            };
            let left = still_overlapping(&found, &ended, &mine, theirs, ships);
            (found, left)
        };
        let shipped = Running {
            plan: 7,
            title: "Parser".into(),
            pulls: vec![5, 6],
            ..Running::default()
        };
        let (_, one) = left(&shipped, &[pull(5), pull(6)], true);
        assert_eq!((one[0].pull, &one[0].pulls[..]), (Some(6), &[6][..]));
        assert_eq!(
            one[0].message,
            "Shares 1 file with plan 7 (open pull request #6)"
        );
        assert!(left(&shipped, &[pull(5)], true).1.is_empty());

        // Each of its pull requests changes another file, which its step's commit has too.
        let mut each = shipped.clone();
        each.files
            .add_sure(&["src/x.rs".to_owned(), "src/y.rs".to_owned()]);
        for can_wait in [true, false] {
            waitable.set(can_wait);
            let (found, one) = left(&each, &[pull(5), changes(6, "src/y.rs")], true);
            assert_eq!(found[0].files, ["src/x.rs", "src/y.rs"]);
            assert_eq!(one[0].files, ["src/y.rs"]);
            assert_eq!(one[0].sure, BTreeMap::from([("src/y.rs".to_owned(), 1)]));
            assert_eq!((one[0].pull, one[0].repo.clone()), (Some(6), Some(repo())));
            assert_eq!(
                one[0].message,
                "Shares 1 file with plan 7 (open pull request #6)"
            );
        }
        waitable.set(true);

        let names = Running {
            pulls: vec![5],
            ..running_text(7, "Parser", "docs @w:f Change src/x.rs")
        };
        for more in [true, false] {
            let (_, still) = left(&names, &[pull(5)], more);
            assert_eq!((still[0].plan, still[0].pull), (Some(7), None));
            assert_eq!(still[0].message, "Shares 1 file with plan 7 (Parser)");
        }

        // Found before the plan opened its pull request, which shipped its commit.
        let mut committed = Running {
            pulls: vec![5],
            ..Running::default()
        };
        committed.plan = 7;
        committed.files.add_sure(&["src/x.rs".to_owned()]);
        assert!(left(&committed, &[], false).1.is_empty());
        let (found, still) = left(&committed, &[], true);
        assert_eq!(still, found);
        committed.pulls = vec![6];
        let (found, still) = left(&committed, &[], false);
        assert_eq!(still, found);
    }

    /// Issue #5226: once the step that also named a file of an open pull request ends, the plan
    /// can wait for that pull request alone, where it can wait for the repository's at all.
    #[test]
    fn an_overlap_left_with_a_pull_request_alone_offers_to_wait_for_it() {
        let mine = PlanFiles::guessed(["src/x.rs"]);
        let repo = repo_key("github.com", "acme/app");
        let pull = OpenPull {
            number: 5,
            title: "Change 5".into(),
            files: BTreeSet::from(["src/x.rs".to_owned()]),
        };
        let before = Running {
            pulls: vec![5],
            ..running_text(7, "Parser", "docs @w:f Change src/x.rs")
        };
        let after = Running {
            to_change: PlanFiles::default(),
            ..before.clone()
        };
        let ended = Ended {
            stepped: BTreeSet::from([7]),
            ..Ended::default()
        };
        let ships = |_| Ships {
            open: BTreeSet::from([(Some(repo.clone()), 5)]),
            ..Ships::default()
        };
        for (waitable, pulls) in [(true, vec![5]), (false, vec![])] {
            let mut found = overlaps(
                &mine,
                &[],
                std::slice::from_ref(&before),
                std::slice::from_ref(&pull),
                waitable,
            );
            found[0].repo = Some(repo.clone());
            assert!(found[0].pulls.is_empty(), "docs may change it too");
            let left =
                still_overlapping(&found, &ended, &mine, std::slice::from_ref(&after), ships);
            assert_eq!((left[0].pull, &left[0].pulls), (Some(5), &pulls));
        }
    }

    /// Issue #4172: an overlap wait for plan 7 ends only once none of its steps left may change
    /// files: a sign-off, a question, an availability step and one that only reads don't hold it.
    /// Any other step does, whatever its text names: it may change more than it names. A sign-off
    /// does where asking for changes at it runs such a step again: one it follows, one between
    /// them, or one an earlier sign-off asked again can send back.
    #[test]
    fn only_a_step_left_that_changes_no_files_lets_an_overlap_wait_end() {
        let fix = "fix @w:f Change src/x.rs";
        for (steps, may) in [
            ("live approve @me Is it live?", false),
            ("back online @w", false),
            ("ask @workiq Who decides?", false),
            ("look @w:f access=read Read src/x.rs", false),
            ("docs @w:f Change docs/x.md", true),
            (
                "docs @w:f Change docs/x.md before refactoring the parser",
                true,
            ),
            ("more @w:f Fix what the review found", true),
            ("docs @w:f issue=#12 Change docs/x.md", true),
            ("more after fix @w:f apply=fix Change docs/x.md", true),
            ("ship after fix pr @w:f", true),
            ("all team @w:f Change docs/x.md", true),
            ("ok after fix approve @me Ok?", true),
            ("ok after fix approve @me changes=0 Ok?", false),
            (
                "ship after fix pr @w:f\nlive after ship approve @me Live?",
                false,
            ),
            (
                "ship after fix pr @w:f\nlive after fix,ship approve @me Live?",
                true,
            ),
            (
                "look after fix @w:f access=read Read src/x.rs\nok after look approve @me Ok?",
                false,
            ),
            (
                "look @w:f access=read Read src/x.rs\nfirst after fix,look approve @me Ok?\n\
                 last after look,first approve @me Ok?",
                true,
            ),
        ] {
            let plan = Plan::parse(&format!("{fix}\n{steps}")).unwrap();
            let step = plan.steps.last().unwrap();
            assert_eq!(may_change_files(&plan, step), may, "{steps}");
        }
    }

    /// Issue #4172: a plan left with only steps that change no files isn't an overlap any more,
    /// and a wait for it ends, saying why, but still names the files both change.
    #[test]
    fn a_plan_left_with_nothing_to_change_ends_a_wait_for_it_and_says_why() {
        let files = ["src/x.rs".to_owned()];
        let mine = PlanFiles::guessed(files.clone());
        let holds = running_text(7, "Parser", "fix @w:f Change src/x.rs");
        let left = |plan: u64, steps: &[&str], merged: &[u64]| Running {
            plan,
            left: Some(Left {
                steps: steps.iter().map(|&step| step.to_owned()).collect(),
                merged: merged.to_vec(),
            }),
            ..holds.clone()
        };
        let overlapping = |running: &Running| {
            let running = std::slice::from_ref(running);
            !overlaps(&mine, &[], running, &[], true).is_empty()
        };
        assert_eq!(holds.settled(7), None);
        assert!(overlapping(&holds));
        for (running, said) in [
            (
                left(7, &["live"], &[5]),
                "plan 7's pull request #5 merged; its remaining step `live` changes no files",
            ),
            (
                left(7, &["back", "ask", "look"], &[1, 2]),
                "plan 7's pull requests #1 and #2 merged; its remaining steps `back`, `ask` and \
                 `look` change no files",
            ),
            (
                left(7, &["ok"], &[]),
                "plan 7's steps that change files are done; its remaining step `ok` changes no \
                 files",
            ),
            (
                left(9, &["live"], &[5]),
                "plan 7 was resumed as plan 9, whose pull request #5 merged; its remaining step \
                 `live` changes no files",
            ),
        ] {
            assert_eq!(running.settled(7).as_deref(), Some(said));
            assert!(!overlapping(&running), "{said}");
            assert_eq!(both_change(&mine, &running), files, "a wait still names it");
        }
    }

    /// The two sentences of #2346 that made plan 1861 wait for hours: plan 1855's step names
    /// scripts/evidence.py only as what reads the claims files, and #2326's text, in plan
    /// 1861's steps, only cites src/mcp.rs as the cause, also after a change word. Neither
    /// says its step changes the file: plan 1861, which changes scripts/evidence.py, overlaps
    /// neither with plan 1855 nor with plan 1824, which changes src/mcp.rs.
    #[test]
    fn paths_a_step_cites_as_context_or_cause_make_no_overlap() {
        let claims =
            "add each test … to its claim in the claims file that scripts/evidence.py reads";
        let cause = "the lead's tools MCP server is built with `timeout_secs: None` (`src/mcp.rs`)";
        assert!(files_changed(claims).is_empty());
        assert!(files_changed(cause).is_empty());
        let running = [
            running_text(1855, "Claims", &format!("claims @w:f {claims}")),
            running_text(
                1824,
                "Lead tools",
                "tools @w:f Change src/mcp.rs: add a tool",
            ),
        ];
        assert!(running[0].files.files.is_empty(), "{:?}", running[0].files);
        let plan = Plan::parse(&format!(
            "checks @w:f Change scripts/evidence.py: check each claim's tests\n\
             cause @w:f {cause}\n\
             fix @w:f Fix #2326: {cause}. Give the lead's tool calls a time limit."
        ))
        .unwrap();
        let files = plan_files(&plan, &ChangedFiles::new());
        assert_eq!(
            files.files,
            BTreeSet::from(["scripts/evidence.py".to_owned()])
        );
        assert!(overlaps(&files, &[], &running, &[], true).is_empty());
    }

    /// Issue #2346: "Change `src/mcp.rs`: …" says the step changes src/mcp.rs, so it still
    /// overlaps with plan 1824, which changes it too. Each plan keeps the sentence that says it
    /// changes the file, for its wait to show, also where a step names the file by its name
    /// alone.
    #[test]
    fn a_change_sentence_naming_the_file_still_overlaps_and_keeps_its_sentence() {
        let change = "Change `src/mcp.rs`: give the lead's tools MCP server a time limit.";
        let plan = Plan::parse(&format!("fix @w:f {change} Read first: docs/lead.md")).unwrap();
        let files = plan_files(&plan, &ChangedFiles::new());
        let theirs = "Add a tool to src/mcp.rs that lists the servers";
        let running = [running_text(
            1824,
            "Lead tools",
            &format!("tools @w:f {theirs}"),
        )];
        let found = overlaps(&files, &[], &running, &[], true);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(
            found[0].message,
            "Shares 1 file with plan 1824 (Lead tools)"
        );
        let said = |step: &str, text: &str| Sentence {
            step: step.into(),
            text: text.into(),
        };
        assert_eq!(files.sentence("src/mcp.rs"), Some(&said("fix", change)));
        assert_eq!(
            running[0].files.sentence("src/mcp.rs"),
            Some(&said("tools", theirs))
        );

        let bare = Plan::parse("fix @w:f Then fix the time limit in mcp.rs").unwrap();
        let files = plan_files(&bare, &ChangedFiles::new());
        let found = overlaps(&files, &[], &running, &[], true);
        assert_eq!(found[0].files, ["src/mcp.rs"]);
        assert_eq!(
            files.sentence(&found[0].files[0]),
            Some(&said("fix", "Then fix the time limit in mcp.rs"))
        );
    }

    /// Issue #2346: the list under a sentence that says the step changes what follows counts,
    /// each file with that sentence and its item, which goes on over the lines indented under
    /// it; so does the list under "Change the parser as follows:". The lists under "Read
    /// first:" and under a line that says neither don't, but an item there that says it
    /// changes a file does.
    #[test]
    fn the_list_under_a_change_sentence_counts_and_other_lists_dont() {
        let named = changes_named(
            "Change these files:\n\
             - src/plan/waits.rs: count only\n  the paths of change sentences\n\
             - `src/plan_draft.rs`, which src/plan.rs uses\n\
             \n\
             Context:\n\
             - src/mcp.rs builds the lead's tools\n\
             - docs/plan-conventions.md\n\
             Read first:\n\
             - docs/ux-guidelines.md\n\
             - Add a test to tests/ui.rs\n\
             Change the parser as follows:\n\
             1. src/plan/parsing.rs: accept empty input",
        );
        let said: Vec<(&str, &str)> = named
            .iter()
            .map(|(file, sentence)| (file.as_str(), sentence.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                (
                    "src/plan/parsing.rs",
                    "Change the parser as follows: src/plan/parsing.rs: accept empty input"
                ),
                (
                    "src/plan/waits.rs",
                    "Change these files: src/plan/waits.rs: count only the paths of change \
                     sentences"
                ),
                (
                    "src/plan_draft.rs",
                    "Change these files: `src/plan_draft.rs`, which src/plan.rs uses"
                ),
                ("tests/ui.rs", "Add a test to tests/ui.rs"),
            ]
        );
    }

    /// Issue #2346: a path counts where its sentence says the step changes it: after a change
    /// word given as an instruction, before a colon that starts the sentence, in the phrase
    /// that starts it with where (`In X, change …`), after a clause that ends where what a
    /// change word adds or removes goes, and in a clause that is what the step changes. Not
    /// where the sentence says something else of it, such as what a thing in it is.
    #[test]
    fn a_path_counts_only_where_its_sentence_says_the_step_changes_it() {
        for (text, changed) in [
            (
                "Change names_one in src/plan/conventions.rs so that src/plan.rs works",
                &["src/plan/conventions.rs"][..],
            ),
            ("Edit docs/x.md to say so", &["docs/x.md"]),
            (
                "Create docs/new.md with the steps that docs/old.md lists",
                &["docs/new.md"],
            ),
            (
                "In src/plan/waits.rs, change files_changed so that src/plan.rs works",
                &["src/plan/waits.rs"],
            ),
            (
                "In src/mcp.rs, the lead's tools are built without a time limit",
                &[],
            ),
            (
                "Add each test that it adds to its claim in evidence/claims/2346.json",
                &["evidence/claims/2346.json"],
            ),
            (
                "Remove the check that runs twice from src/plan/waits.rs",
                &["src/plan/waits.rs"],
            ),
            ("Add a field used by src/b.rs to src/a.rs", &["src/a.rs"]),
            (
                "Add each test to its claim in the file scripts/evidence.py reads",
                &[],
            ),
            (
                "Fix the plan card: the line in ui/app.js should show the sentence",
                &["ui/app.js"],
            ),
            (
                "Fix #2326: the MCP server in src/mcp.rs is built with `timeout_secs: None`",
                &[],
            ),
            (
                "Show each wait's sentence on the plan card (ui/app/40-plans.js)",
                &["ui/app/40-plans.js"],
            ),
            ("`src/mcp.rs`: add a time limit", &["src/mcp.rs"]),
            ("src/mcp.rs: the lead's tools are built there", &[]),
            (
                "Change how src/pulls.rs counts and what is shown in ui/app.js",
                &["src/pulls.rs", "ui/app.js"],
            ),
            (
                "Change the guess the overlap check makes\nfrom a step's text in src/plan/waits.rs.",
                &["src/plan/waits.rs"],
            ),
            (
                "The change in src/x.rs broke it; plans that both change src/y.rs wait.",
                &[],
            ),
            (
                "Change src/a.rs, but don't change src/b.rs or what src/c.rs reads.",
                &["src/a.rs"],
            ),
            ("Don't forget to update docs/x.md", &["docs/x.md"]),
            (
                "Make sure the tests in tests/ui.rs pass, then make the card show it in ui/app.js",
                &["ui/app.js"],
            ),
            (
                "You should update docs/x.md; plans that will change src/y.rs wait",
                &["docs/x.md"],
            ),
        ] {
            let found: Vec<String> = files_changed(text).into_iter().collect();
            assert_eq!(found, changed, "{text:?}");
        }
    }

    /// The files step text `text` says the step changes, and why its task's workspace refuses
    /// to change `.proofkin/plan-conventions.md`, if it does (#2443).
    fn proofkin_write(text: &str) -> (Vec<String>, Option<String>) {
        let dir = tempfile::tempdir().unwrap();
        let named: Vec<String> = files_changed(text).into_iter().collect();
        let workspace = crate::llm::policy::Workspace::new(dir.path())
            .unwrap()
            .with_changes(&named);
        (
            named,
            workspace.check_write(".proofkin/plan-conventions.md"),
        )
    }

    /// Issue #2443: "Fix tests/net.rs. Don't change .proofkin/plan-conventions.md." names only
    /// tests/net.rs as a file the step changes, so its task may not change the conventions. No
    /// negated clause counts: "never touch", "leave … as it is", "keep … unchanged", "avoid
    /// changing", nor a file named before a comma to "make no changes".
    #[test]
    fn a_proofkin_file_a_step_says_not_to_change_is_not_one_its_task_may_change() {
        for text in [
            "Fix tests/net.rs. Don't change .proofkin/plan-conventions.md.",
            "Fix tests/net.rs and never touch .proofkin/plan-conventions.md.",
            "Fix tests/net.rs, but leave .proofkin/plan-conventions.md as it is.",
            "Fix tests/net.rs and keep .proofkin/plan-conventions.md unchanged.",
            "Fix tests/net.rs and avoid changing .proofkin/plan-conventions.md.",
            "In .proofkin/plan-conventions.md, make no changes; fix tests/net.rs.",
        ] {
            let (named, refused) = proofkin_write(text);
            assert_eq!(named, ["tests/net.rs"], "{text}");
            let why = refused.unwrap_or_default();
            assert!(
                why.contains("only when its step names the file"),
                "{text}: {why}"
            );
        }
    }

    /// Issue #2443: "Add a test in src/parse.rs, as .proofkin/plan-conventions.md asks." names
    /// only src/parse.rs as a file the step changes: a clause that starts with "as" cites what
    /// the step follows, to its comma, so its task may not change the conventions. Nor does a
    /// file named before a colon count when what follows reads it first (`X: follow it, and
    /// add …`). One the change word applies to still counts, before such a clause or with "as
    /// well as".
    #[test]
    fn a_proofkin_file_a_step_cites_as_what_it_follows_is_not_one_its_task_may_change() {
        for text in [
            "Add a test in src/parse.rs, as .proofkin/plan-conventions.md asks.",
            "Add a test in src/parse.rs as described in .proofkin/plan-conventions.md.",
            "`.proofkin/plan-conventions.md`: follow it, and add a test in src/parse.rs.",
        ] {
            let (named, refused) = proofkin_write(text);
            assert_eq!(named, ["src/parse.rs"], "{text}");
            let why = refused.unwrap_or_default();
            assert!(
                why.contains("only when its step names the file"),
                "{text}: {why}"
            );
        }
        for text in [
            "Add a rule to .proofkin/plan-conventions.md, as the review asks.",
            "Change src/parse.rs as well as .proofkin/plan-conventions.md.",
        ] {
            let (named, refused) = proofkin_write(text);
            assert!(
                named
                    .iter()
                    .any(|file| file == ".proofkin/plan-conventions.md"),
                "{text}: {named:?}"
            );
            assert_eq!(refused, None, "{text}");
        }
    }

    /// Issue #2443: a protected folder's bare name, which a step names to say what a rule or a
    /// scan covers (`.cursor`, `.git`, `.vscode`), is no file the step changes; a path past
    /// such a folder (`.git/hooks/x`) is, and so is a credential file's bare name (`.env`),
    /// which the plan check still refuses.
    #[test]
    fn a_protected_folders_bare_name_is_no_file_a_step_changes() {
        let changed = |text: &str| files_changed(text).into_iter().collect::<Vec<_>>();
        assert_eq!(
            changed("Change src/llm/policy.rs to also protect .cursor"),
            ["src/llm/policy.rs"]
        );
        assert_eq!(
            changed("Fix the scanner in src/scan.rs to skip .git and .vscode"),
            ["src/scan.rs"]
        );
        assert_eq!(changed("Add .env to .gitignore"), [".env"]);
        assert!(crate::llm::policy::change_refusal(".env").is_some());
        assert_eq!(
            changed("Update .git/hooks/x to run cargo fmt"),
            [".git/hooks/x"]
        );
        assert!(crate::llm::policy::change_refusal(".git/hooks/x").is_some());
    }

    /// Issue #2443: an "as" right after what a change word changes names what it becomes, not
    /// what the step follows, so the path after it is a file the step changes.
    #[test]
    fn a_path_after_as_that_names_what_a_change_makes_is_one_the_step_changes() {
        for (text, file) in [
            (
                "Add the parser fixture as tests/fixtures/parse.json",
                "tests/fixtures/parse.json",
            ),
            (
                "Save the output as tests/fixtures/out.json",
                "tests/fixtures/out.json",
            ),
        ] {
            let named: Vec<String> = files_changed(text).into_iter().collect();
            assert_eq!(named, [file], "{text}");
        }
        // What the step follows still isn't one it changes.
        for text in [
            "Add a test as .proofkin/plan-conventions.md asks.",
            "Add a test as described in .proofkin/plan-conventions.md.",
        ] {
            assert!(files_changed(text).is_empty(), "{text}");
        }
    }

    /// A path cited as what the step does likewise, with "as" before it and "does" or "do"
    /// after it, isn't one the step changes, though the "as" comes right after what a change
    /// word changes and an adverb or another path stands between.
    #[test]
    fn a_path_cited_as_doing_likewise_is_not_one_the_step_changes() {
        for text in [
            "Add retries as src/github.rs already does.",
            "Add tests as src/a.rs and src/b.rs do.",
        ] {
            assert!(files_changed(text).is_empty(), "{text}");
        }
    }

    /// Issue #2346: once a step has a commit, the files it changed stand for it, whatever its
    /// text says. A step whose text only cites src/mcp.rs overlaps with plan 1824 once its
    /// commit changed src/mcp.rs, for sure on its side and without a sentence; one whose text
    /// says it changes src/mcp.rs doesn't once its commit changed only src/lead.rs.
    #[test]
    fn a_step_with_a_commit_overlaps_by_its_diff_not_its_text() {
        let running = [running_text(
            1824,
            "Lead tools",
            "tools @w:f Change src/mcp.rs: add a tool",
        )];
        let found = |files: &PlanFiles| overlaps(files, &[], &running, &[], true);
        let commit = |file: &str| {
            ChangedFiles::from([("fix".to_owned(), BTreeSet::from([file.to_owned()]))])
        };
        let cites = Plan::parse(
            "fix @w:f Fix #2326: the lead's tools MCP server is built with \
             `timeout_secs: None` (`src/mcp.rs`).",
        )
        .unwrap();
        assert!(found(&plan_files(&cites, &ChangedFiles::new())).is_empty());
        let files = plan_files(&cites, &commit("src/mcp.rs"));
        let overlap = found(&files);
        assert_eq!(overlap.len(), 1, "{overlap:#?}");
        assert_eq!(
            overlap[0].sure,
            BTreeMap::from([("src/mcp.rs".to_owned(), 1)])
        );
        assert_eq!(files.sentence("src/mcp.rs"), None);

        let says = Plan::parse("fix @w:f Change src/mcp.rs: add a time limit").unwrap();
        assert_eq!(found(&plan_files(&says, &ChangedFiles::new())).len(), 1);
        let files = plan_files(&says, &commit("src/lead.rs"));
        assert!(found(&files).is_empty(), "{files:#?}");
        assert!(files.sentences.is_empty());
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
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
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
            "Shares 1 file with open pull request #1167 (Outline)"
        );
    }
}
