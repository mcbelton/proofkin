//! Fix main first (#1879): the boss takes the open issues labeled `P0` of the repositories it
//! links as urgent work, tells a flaky test from a real break, and drafts and starts the plan
//! that fixes it. The workflows open those issues when main fails (#1877: "CI is failing on
//! main", "Windows CI is failing on main", "UX check is failing on main"), comment on them when
//! it fails again, and close them once main passes.
//!
//! - **Intake.** About a minute after the boss starts ([`FIRST_LOOK`]), it looks for the open
//!   issues labeled `P0` of each repository it links ([`look`]). It looks again at once when a
//!   workflow run completes on a repository's default branch or an issue there is labeled `P0`
//!   (#2522, see [`Wakes`]); else every minute while a repository's GitHub event subscription is
//!   down, every 5 to 10 minutes while all are up, and every [`TICK`] while it links none (every
//!   [`SOON`] while a re-run's result or the owner's answer to a revert is awaited). It takes
//!   each once, across a restart too: the profile's `fix-main.json` keeps what it took
//!   ([`State`]). It comments on the issue that it took it and what it will do, and the feed and
//!   the audit log say so. It takes a person's issue only when its author can push to the
//!   repository.
//! - **One agent per issue.** The owner's agents share the owner's GitHub account, so the take
//!   comment ends with a hidden marker naming the agent's endpoint id. An agent leaves an issue
//!   another agent took to that one, posting no take comment of its own, and takes it over only
//!   once that agent hasn't acted on it for [`TAKE_OVER_AFTER`] (see [`takers`]). Once that
//!   agent found the issue real, the one that left it holds its merges too. Right before it
//!   re-runs, comments a verdict or starts a plan, an agent reads again that it still holds the
//!   issue: of agents whose takes GitHub listed late, only the first acts.
//! - **Triage.** An issue a workflow opened about a failed run (its author is a bot and its text
//!   names the run) is triaged, and so is a person's issue that names a run of the repository
//!   that failed on its default branch. An attempt of the run later than the one it failed on
//!   answers it, whoever started it: the boss re-runs nothing, and waits while it runs. Else
//!   main having recovered answers it: the newest completed run of that workflow on a commit
//!   that comes after the failing one passed (see [`recovered`]). Else a newer run of that
//!   workflow on the same commit, or an earlier one, that passed answers it; else the boss
//!   re-runs the run's failed jobs once (`gh run rerun RUN --failed`) and waits for the result.
//!   GitHub refusing that re-run because another already runs (HTTP 403, "This workflow is
//!   already running") is no verdict: the boss waits for that one. Nor is a failure that may
//!   pass (a server error, a rate limit, a timeout): the next look tries again, and finds the
//!   attempt if GitHub started it. Only a definitive refusal makes the issue real. Passed, the
//!   issue is **flaky**: the boss says so on it with the run, labels it `flaky`, removes `P0`,
//!   and drafts a plan at priority high that makes each failing test deterministic, finding why
//!   it fails without a change, never raising a timeout or adding a retry. An issue whose text
//!   reports only jobs GitHub cancelled after they ran past its time limit, naming no failing
//!   test, is **GitHub's failure** when its re-run passes (#3120): the boss closes it with no
//!   `flaky` label and no plan. Its run's cancelled attempt counts as failed. So is one whose
//!   text names a step that timed out, when nothing else failed (#4336, see [`timed_out`]):
//!   GitHub's or a slow runner's failure. Failed again, it is a **real** break: the boss drafts
//!   an urgent plan that names the failing tests, or the step that timed out, the failing
//!   commit, the last commit main passed on and the pull requests merged between; its first step
//!   finds the merge that broke main by testing the merges in that range, then it fixes the
//!   break forward. Before it calls a failure real, and again right before it drafts that plan,
//!   the boss reads main again: recovered since, it closes the issue as **recovered**, naming
//!   the run that passed and its commit, drafts no plan and holds no merge. The boss puts the
//!   run's evidence in that step's text, as steps can't run `gh`: the failing jobs, the ends of
//!   their logs and the UX check's failing screens, each part it couldn't read named as missing
//!   (see [`evidence`]).
//!   A person's issue that names no failed run on the default branch skips the triage: it is
//!   **urgent** work, its plan is urgent, and it holds no merge, since `P0` also means a release
//!   or the boss is blocked.
//! - **Where its steps run.** While work is kept off the boss's machine, the plan's steps go to
//!   their folder's squad, not to that machine's agents by name; only those no other member can
//!   run stay there, and the plan's description says why (see [`placing`]).
//! - **Nothing to wait for.** Its plan starts at once: the boss leaves out of the draft every wait
//!   for another plan, a pull request or overlapping work, and the plan's card and the issue say
//!   which (#4938, see [`placing`]). A wait for anything else, such as a release's issue, stays.
//! - **One plan per break.** Each plan works on its issue (`issue=` on the step that fixes it),
//!   so its card links the issue and its pull request closes it. A new failure of a workflow
//!   comments on its open issue, which is taken once; the plan's steps read the issue's comments
//!   first. A real issue of a repository whose break another plan already fixes starts no plan:
//!   the boss notes it on that plan's issue, and gives it a plan of its own only once that plan
//!   has ended while the issue is still open, and no run of the issue's workflow that tries the
//!   fix that plan merged is queued or in progress (see [`merged_fix`]). Nor does an issue that
//!   any plan waiting or running on this agent works on already (`track:` or a step's `issue=`),
//!   whoever started it (#3851): the boss looks before it drafts and again right before it starts
//!   the plan, says so on the issue, and follows that plan as the issue's, never changing it. An
//!   issue that was closed, or lost its `P0`, while its plan was drafted gets none either, and
//!   says why.
//! - **Priority from labels.** A plan drafted for an issue takes its priority from the issue's
//!   priority label (see [`crate::plan_draft`]). In the same looks, the boss reads the priority
//!   labels of the issues whose plans wait or run: when one changes, its plan's priority does,
//!   and the feed says so. The triage's own priorities stand: a flaky issue's plan stays high,
//!   though the boss removed its `P0` label.
//! - **Merge hold.** While a real issue is open in a repository, the boss merges no other pull
//!   request there: only one whose Closes names the issue, one of a plan that tracks its run on
//!   it, or one its owner released with Merge anyway. The held ones keep their place in the
//!   merge queue, and go on in their order once the issue closes (see [`hold`]). A flaky issue
//!   holds nothing, nor does an urgent one.
//! - **Revert.** If no fix merged within the profile's limit (2 hours by default), the boss
//!   proposes reverting the pull request the plan found broke main, and asks its owner first,
//!   always (see [`revert`]).
//! - **Resolved.** Once the boss's plan for a real issue has ended, a plan on it passed with its
//!   pull requests merged and main is green again, the boss closes as not planned the step
//!   issues earlier plans on it left open, then the issue (see [`resolved`]).
//!
//! The profile setting Fix main first (`proofkin plans fix-main-first on|off`,
//! `PUT /api/plans/fix-main-first`) lets the boss act on its own for the triage and the plan;
//! off, it takes no issue and does none of it. Unset, it is on only for an agent that runs plans
//! for its owner ([`on`]): a worker leaves `P0` issues to its boss. The plans Fix main first
//! starts say they came [`VIA`] it, so they don't make a worker count as one.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use async_trait::async_trait;
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use crate::audit::{AuditLog, FixMainEvent, FixMainRecord};
use crate::plan::{NamedIssue, Plan, Priority};
use crate::profile::Profile;

pub(crate) mod evidence;
pub(crate) mod github;
pub mod hold;
mod merged_fix;
mod placing;
mod recovered;
mod resolved;
pub mod revert;
mod takers;
mod timed_out;
mod wakes;

use github::{Github, OpenIssue, Rerun, Run};
pub(crate) use github::{already_running, stopped_step};
use merged_fix::Awaited;
pub use merged_fix::MergedFix;
pub use placing::Members;
pub(crate) use placing::unheld;
use recovered::{MainNow, recovered_answer};
use takers::Claim;
pub use takers::TakenByOther;
pub use timed_out::TimedOut;
pub use wakes::Wakes;

/// The label of the issues the boss takes.
pub const P0: &str = "P0";
/// The label of an issue the triage found flaky.
pub const FLAKY: &str = "flaky";
/// How long after the boss starts it first looks: its peers connect again meanwhile.
pub const FIRST_LOOK: Duration = Duration::from_secs(60);
/// How often it looks while it links no repository (see [`Wakes::wait`]).
pub const TICK: Duration = Duration::from_secs(5 * 60);
/// How often it looks while a re-run's result, or the owner's answer to a revert, is awaited.
pub const SOON: Duration = Duration::from_secs(60);
/// How long the agent that took a `P0` issue may go without acting on it before another agent
/// of the owner may take it over (see [`takers`]).
pub const TAKE_OVER_AFTER: Duration = Duration::from_secs(60 * 60);
/// How long a plan that couldn't be drafted or started waits before the boss tries again.
const RETRY_MS: u64 = 30 * 60 * 1000;
/// Who drafts and starts the plans, as the activity and the audit say.
pub const BY: &str = "the boss (Fix main first)";
/// How the plans it starts say they came, on their steps' cards and in their runs' progress
/// and records (see [`on`]).
pub const VIA: &str = "Fix main first";
/// How the comment that says the triage found an issue real starts: an agent the issue was
/// left to reads it (see [`takers`]).
const REAL: &str = "**Real**: ";
/// How the comment that closes an issue whose failure main recovered from starts.
const RECOVERED: &str = "**Recovered**: ";
/// How the comment that closes an issue whose only failure was GitHub's, or a slow runner's,
/// starts (#3120, #4336).
const GITHUBS: &str = "**GitHub's failure**: ";
/// How report-failure says GitHub cancelled a job after it ran past its time limit (#3120), on a
/// line that a line saying whether GitHub kept its log ([`KEPT_LOG`]) follows. The line names
/// the run's attempt the job was cancelled in after [`IN_ATTEMPT`], and the issue says
/// [`ONLY_CANCELLED`] when no other job failed.
const PAST_TIME_LIMIT: &str = "cancelled after running past its time limit";
const KEPT_LOG: &str = "GitHub kept its log:";
const IN_ATTEMPT: &str = " in attempt ";
const ONLY_CANCELLED: &str = "No other job failed.";
/// The most failing tests and merged pull requests a plan's goal names, and the most characters
/// of failing tests, which keeps the goal within [`crate::plan_draft::MAX_GOAL`].
const MAX_TESTS: usize = 20;
const MAX_PULLS: usize = 30;
const MAX_TESTS_CHARS: usize = 1_500;
/// What the drafter is told of waits. The boss leaves them out of the draft whatever it writes
/// (see [`placing::unheld`]).
const NO_WAITS: &str = "The plan starts at once, ahead of other work: write no wait: line, and no \
     after, for another plan, a pull request or overlapping work, whatever the plan conventions \
     say. Keep a wait: line only for something else the fix needs first, such as a release's issue.";

/// A plan that waits or runs on the boss.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivePlan {
    /// Its id on this agent, and its run's.
    pub plan: u64,
    pub run: String,
    pub priority: Priority,
    /// The issues it works on, as `(owner/name, number)` (see [`live_issues`]): its priority
    /// follows the first's label.
    pub issues: Vec<(String, u64)>,
}

impl LivePlan {
    /// Whether it works on issue `number` of `repo`.
    fn works_on(&self, repo: &str, number: u64) -> bool {
        self.issues
            .iter()
            .any(|(on, n)| *n == number && on.eq_ignore_ascii_case(repo))
    }
}

/// What Fix main first needs of the boss that runs it.
#[async_trait]
pub trait Boss: Send + Sync {
    /// The plan `ask` asks for, which the profile's model drafts (see [`crate::plan_draft`]);
    /// refused when it doesn't check out.
    async fn draft(&self, ask: crate::plan_draft::Ask) -> Result<String>;
    /// Starts plan `text`: its id and its run's.
    async fn start(&self, text: String) -> Result<(u64, String)>;
    /// Who may run the plans' steps now, and whether work is kept off this machine (see
    /// [`Members`]). None: the plans start as drafted.
    fn members(&self) -> Option<Members> {
        None
    }
    /// The plans that wait or run.
    fn plans(&self) -> Vec<LivePlan>;
    /// Sets plan `plan`'s priority to `to` for `by`, which the audit log keeps: what it was,
    /// or none when it was that already or the plan doesn't run.
    fn set_priority(&self, plan: u64, to: Priority, by: &str) -> Option<Priority>;
    /// Says `text` in the feed, at `level` (`info` or `warn`).
    fn tell(&self, level: &str, text: &str);
    /// A record was added to the audit log.
    fn audited(&self) {}
    /// The diagnosis and shipping status of the running fix, by run id (see [`revert`]).
    fn fix_progress(&self, run: &str) -> Option<revert::Progress>;
    /// Asks the owner to approve `text`, titled `title`, as request `key`, unless that request
    /// was asked already: their answer once they gave it (true: approved), none while it waits.
    /// The boss never acts on a revert without it.
    fn approval(&self, key: &str, title: &str, text: &str) -> Option<bool>;
}

/// Where a `P0` issue came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum Source {
    /// A workflow opened it about its failed run `run`.
    Workflow { run: u64 },
    /// A person who can push to the repository opened it. `run`: the run of the repository that
    /// failed on its default branch that its text names, which the triage answers as a
    /// workflow's; none when it names no such run.
    Person {
        login: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run: Option<u64>,
    },
}

/// What the triage found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Main is broken: the run on the default branch that a workflow's issue, or a person's,
    /// names failed, and the triage found it no flake. Its merges are held while it is open.
    Real,
    /// The tests failed without a change.
    Flaky,
    /// A person's issue that names no failed run on the default branch: urgent work without a
    /// triage, which holds no merge, since `P0` also means a release or the boss is blocked.
    Urgent,
    /// Main recovered before the boss drafted a plan: the newest run of the failed run's
    /// workflow on the default branch, on a later commit, passed (see [`recovered`]). The boss
    /// closed the issue; it gets no plan and holds no merge.
    Recovered,
    /// GitHub's failure, not the tests' (#3120): the issue reports only jobs GitHub cancelled
    /// after they ran past its time limit, as when their runner stopped answering, and they
    /// passed when run again with no change. Or a slow runner's: it reports only steps that
    /// timed out, whose jobs passed so (#4336). The boss closed the issue: it gets no plan, no
    /// `flaky` label, and holds no merge.
    GithubFailure,
}

/// A job report-failure said GitHub cancelled after it ran past its time limit (#3120).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cancelled {
    /// Its name, as the issue's line names it in backticks: empty when it names none, or one
    /// that isn't plain.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub job: String,
    /// Whether GitHub kept its log.
    pub log: bool,
    /// The run's attempt GitHub cancelled it in, as its line names it: none when it names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
}

impl Cancelled {
    /// Whether its line counts for `attempt` of the run: the attempt it names, or any when it
    /// names none.
    fn of_attempt(&self, attempt: u32) -> bool {
        self.attempt.is_none_or(|named| named == attempt)
    }
}

/// What a plan for a broken main names (all checked as they come from GitHub: test ids, commit
/// hashes and numbers only).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Break {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<String>,
    /// The run that failed, and the commit it failed on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The last commit the workflow passed on before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed: Option<String>,
    /// The pull requests merged between, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulls: Vec<u64>,
}

/// The plan the boss started for an issue, or another that worked on it already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRef {
    pub plan: u64,
    pub run: String,
    pub priority: Priority,
    /// Fix main first didn't start it: it worked on the issue already, so the boss follows it
    /// and starts no other (#3851).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub followed: bool,
    /// The boss follows it, but the issue doesn't say so yet: GitHub refused the comment, and
    /// the next look tries again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untold: bool,
}

/// What the boss couldn't do for an issue, and when: it tries again [`RETRY_MS`] later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub text: String,
    pub at_ms: u64,
}

/// A `P0` issue the boss took.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Taken {
    pub title: String,
    pub url: String,
    pub taken_ms: u64,
    pub source: Source,
    /// Open and labeled `P0` at the last look.
    #[serde(default)]
    pub open: bool,
    /// Its labels at the last look, and as the boss changed them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// The comment that the boss took it is posted.
    #[serde(default)]
    pub commented: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
    /// What answered the triage, in words, with its run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// The verdict is commented on the issue and said in the feed.
    #[serde(default)]
    pub told: bool,
    /// A flaky issue is labeled `flaky`, without `P0`.
    #[serde(default)]
    pub labeled: bool,
    /// The attempt its run failed on, once that attempt's failed jobs were re-run: by this
    /// agent, or first by another agent or a person, as when GitHub refused this agent's re-run
    /// as already running. The run's next attempt answers the triage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<Break>,
    /// The jobs its text says GitHub cancelled after they ran past its time limit (#3120): the
    /// attempt of its run each names, cancelled, counts as failed, and with no failing test
    /// named and [`Taken::only_cancelled`], a re-run that passes makes it GitHub's failure, not
    /// a flaky one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cancelled: Vec<Cancelled>,
    /// Its text says no other job failed ([`ONLY_CANCELLED`]): report-failure found no job it
    /// needs failed besides those GitHub cancelled (#3120).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_cancelled: bool,
    /// The steps its text says timed out (#4336): with no failing test named and no other job
    /// failed, as its text ([`Taken::only_cancelled`]) or GitHub's list of the run's jobs
    /// ([`Taken::only_timed_out`]) says, a re-run that passes makes it GitHub's or a slow
    /// runner's failure, not a flaky one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timed_out: Vec<TimedOut>,
    /// GitHub's list of its run's jobs shows none that failed but for those steps.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_timed_out: bool,
    /// The issue whose plan takes this failure into account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined: Option<u64>,
    /// What the plan it joined merged before it ended: while a run of its workflow that tries it
    /// is queued or in progress, it gets no plan of its own (see [`merged_fix`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<MergedFix>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanRef>,
    /// It was closed, or lost its `P0`, while its plan, or its revert's, was drafted: that plan
    /// didn't start, and the issue says why (#3851). It gets one only once it is open and labeled
    /// `P0` again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dropped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    /// When it was found a real break (Unix milliseconds): the revert limit counts from then
    /// (see [`revert`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub real_ms: Option<u64>,
    /// The revert the boss proposed once no fix merged within the limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revert: Option<revert::Revert>,
    /// The feed heard that the boss is waiting for the fix plan past the revert limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overdue_told: bool,
    /// The issue and the feed heard that find gave no verdict, so the owner decides.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stuck_told: bool,
    /// The issue and the feed heard find's reason why no merge broke main: a resumed find can
    /// give one after it gave no verdict.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_merge_told: bool,
    /// A plan that worked on it passed, its pull requests merged, and main is green again: the
    /// step issues that ended runs on it left open are closed as not planned, and so is it, if
    /// it was still open (see [`resolved`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolved: bool,
    /// Its take comment, whose marker names this agent (see [`takers`]): none before it is
    /// posted, and for an issue taken before the markers, until the next look marks its take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<u64>,
    /// When this agent last showed on the issue that it acts on it (Unix milliseconds): it
    /// took it, or refreshed its marker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acted_ms: Option<u64>,
}

impl Taken {
    /// Whether its run failed only for GitHub's or a slow runner's reasons (#3120): its text
    /// names jobs GitHub cancelled after they ran past its time limit, or steps that timed out
    /// (#4336), no other job failed, and it names no failing test. One whose other jobs failed
    /// too, as an image build or a UX check that lists no test, is triaged as a failure, flaky
    /// if its re-run passes, as a CI-fix round re-runs GitHub's failures only when no other
    /// check failed (#1267).
    fn githubs_only(&self) -> bool {
        let named = !self.cancelled.is_empty() || !self.timed_out.is_empty();
        named && (self.only_cancelled || self.only_timed_out) && self.names_no_test()
    }

    fn names_no_test(&self) -> bool {
        self.facts.as_ref().is_none_or(|f| f.tests.is_empty())
    }
}

/// The `P0` issues the boss took in a repository, by number, and the open ones another agent of
/// the owner took.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issues {
    #[serde(default)]
    pub issues: BTreeMap<u64, Taken>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub others: BTreeMap<u64, TakenByOther>,
}

/// The priority label a waiting or running plan's issue had at the last look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Labeled {
    pub repo: String,
    pub issue: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<Priority>,
}

/// What Fix main first keeps in the profile (`fix-main.json`): the `P0` issues it took, by
/// repository (`owner/name`, in lower case), and the priority label of each waiting or running
/// plan's issue, by the plan's run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repos: BTreeMap<String, Issues>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labeled: BTreeMap<String, Labeled>,
}

impl State {
    pub fn path(profile: &Profile) -> PathBuf {
        profile.dir.join("fix-main.json")
    }

    pub fn load(profile: &Profile) -> Result<Self> {
        let path = Self::path(profile);
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("reading {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn save(&self, profile: &Profile) -> Result<()> {
        crate::store::write_atomic(&Self::path(profile), &serde_json::to_vec_pretty(self)?)
    }

    /// The open `P0` issues of `repo` the boss took, by number.
    pub fn open_issues(&self, repo: &str) -> Vec<(u64, &Taken)> {
        self.repos
            .get(&key(repo))
            .into_iter()
            .flat_map(|issues| issues.issues.iter())
            .filter(|(_, taken)| taken.open)
            .map(|(number, taken)| (*number, taken))
            .collect()
    }

    /// The open `P0` issue of `repo` that says main is really failing, if any: the first.
    pub fn failing(&self, repo: &str) -> Option<u64> {
        self.open_issues(repo)
            .into_iter()
            .find(|(_, taken)| taken.verdict == Some(Verdict::Real))
            .map(|(number, _)| number)
    }

    /// The plan that fixes issue `number` of `repo`: its own, or that of the issue it joined.
    pub(crate) fn plan_for(&self, repo: &str, number: u64) -> Option<&PlanRef> {
        let issues = &self.repos.get(&key(repo))?.issues;
        let taken = issues.get(&number)?;
        taken
            .plan
            .as_ref()
            .or_else(|| issues.get(&taken.joined?)?.plan.as_ref())
    }

    /// Whether issue `number` of `repo` waits for the plan of the issue it joined: it gets a plan
    /// of its own if it is still open once that one ends.
    pub(crate) fn joins_another(&self, repo: &str, number: u64) -> bool {
        let issues = self.repos.get(&key(repo));
        issues
            .and_then(|issues| issues.issues.get(&number))
            .is_some_and(|taken| taken.plan.is_none() && taken.joined.is_some())
    }

    /// Whether this agent, or another of the owner, took issue `number` of `repo`.
    pub(crate) fn took(&self, repo: &str, number: u64) -> bool {
        self.repos.get(&key(repo)).is_some_and(|issues| {
            issues.issues.contains_key(&number) || issues.others.contains_key(&number)
        })
    }

    /// Stops watching the issues taken, and forgets what the agents it left issues to found,
    /// with Fix main first off: they hold no merge and the Health card shows none, until a look
    /// with it on reads them again. True when that changed anything.
    fn unwatch(&mut self) -> bool {
        let mut changed = false;
        for issues in self.repos.values_mut() {
            for taken in issues.issues.values_mut() {
                changed |= std::mem::replace(&mut taken.open, false);
            }
            for other in issues.others.values_mut() {
                changed |= other.verdict.take().is_some();
            }
        }
        changed
    }

    /// The runs of the plans the boss started for the issues it took, reverts' included, not
    /// of those it only follows.
    fn plan_runs(&self) -> BTreeSet<String> {
        self.repos
            .values()
            .flat_map(|issues| issues.issues.values())
            .flat_map(|taken| {
                let revert = taken.revert.as_ref().and_then(|r| r.plan.as_ref());
                [taken.plan.as_ref(), revert]
            })
            .flatten()
            .filter(|plan| !plan.followed)
            .map(|plan| plan.run.clone())
            .collect()
    }
}

/// How a repository is keyed.
fn key(repo: &str) -> String {
    repo.to_ascii_lowercase()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(crate) fn has_label(labels: &[String], name: &str) -> bool {
    labels.iter().any(|l| l.trim().eq_ignore_ascii_case(name))
}

/// The issues a plan that waits or runs works on, as `(owner/name, number)`, as its run takes
/// them (see [`crate::tracker::issues_of_plan`]): those on the profile's own host, where Fix main
/// first takes issues. One of the same name on another host is another issue.
pub fn live_issues(
    profile: &Profile,
    plan: &Plan,
    peers: &[crate::agent::PeerInfo],
    squads: &crate::plan::SquadStore,
) -> Vec<(String, u64)> {
    let own = crate::tracker::own_host(profile);
    crate::tracker::issues_of_plan(profile, plan, peers, squads)
        .into_iter()
        .filter(|issue| issue.repo.host.eq_ignore_ascii_case(&own))
        .map(|issue| (issue.repo.slug, issue.number))
        .collect()
}

/// The workflow run an issue's text names (`…/actions/runs/123…`): the first.
fn run_named(body: &str) -> Option<u64> {
    let (_, rest) = body.split_once("/actions/runs/")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|n| *n > 0)
}

/// The run of `repo` an issue's text names (`…/owner/name/actions/runs/123…`): the first.
pub(crate) fn run_of_repo_named(body: &str, repo: &str) -> Option<u64> {
    let body = body.to_ascii_lowercase();
    let at = body.find(&format!("/{}/actions/runs/", key(repo)))?;
    run_named(&body[at..])
}

/// The failing tests an issue's text lists (`` - `id` `` lines, as #1877's workflows write
/// them), those that are test ids only.
fn failing_tests(body: &str) -> impl Iterator<Item = String> + '_ {
    body.lines().filter_map(|line| {
        let id = line.trim().strip_prefix("- `")?.strip_suffix('`')?;
        test_id(id).then(|| id.to_owned())
    })
}

pub(crate) fn test_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '.' | '/' | '-'))
}

/// Read the triage from GitHub, even when another agent took the issue. Only a
/// report of a run here, from a workflow or a writer, can name tests to leave alone.
/// A pull request that `closes` an issue is there to change its tests.
pub(crate) async fn flaky_tests(
    creds: &crate::github::GithubCredentials,
    repo: &str,
    closes: &[String],
) -> Result<BTreeMap<u64, Vec<String>>> {
    let gh = Github::new(creds.clone());
    let mut tests = BTreeMap::new();
    for issue in gh.open_with(repo, FLAKY).await? {
        let closed = closes
            .iter()
            .any(|reference| hold::names(reference, repo, issue.number));
        if !closed
            && run_of_repo_named(&issue.body, repo).is_some()
            && let Some((_, list)) = issue.body.split_once("Failing tests:")
            && (issue.bot || gh.can_push(repo, &issue.author).await?)
        {
            tests.insert(issue.number, failing_tests(list).collect());
        }
    }
    Ok(tests)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MainCi {
    /// Issue number to the reported run and its list of failing tests, if any.
    pub(crate) issues: BTreeMap<u64, (u64, Vec<String>)>,
    /// Run to its workflow and whether a push started it, including runs named by issues on
    /// earlier pushes.
    pub(crate) workflows: BTreeMap<u64, (u64, bool)>,
    pub(crate) failed_runs: Vec<u64>,
    pub(crate) pending: bool,
}

/// The worker doing a CI fix need not be the boss that took the issue. Read the live
/// list with the folder's account, including breaks still being triaged (#3643).
pub(crate) async fn main_ci(
    creds: &crate::github::GithubCredentials,
    repo: &crate::github::Repo,
    closes: &[String],
) -> Result<MainCi> {
    let gh = Github::new(creds.clone());
    let mut ci = MainCi::default();
    for issue in gh.open_with(&repo.slug, P0).await? {
        let Some(id) = run_of_repo_named(&issue.body, &repo.slug) else {
            continue;
        };
        if has_label(&issue.labels, FLAKY) {
            continue;
        }
        let run = if issue.bot {
            // The reporting workflow itself may still be running.
            gh.run_if_any(&repo.slug, id).await?
        } else if gh.can_push(&repo.slug, &issue.author).await? {
            gh.failed_run(&repo.slug, &repo.branch, &issue.body).await?
        } else {
            None
        };
        let Some(run) = run.filter(|r| r.branch == repo.branch) else {
            continue;
        };
        // As for the merge hold, the pull request fixing main mustn't wait for itself.
        if closes
            .iter()
            .any(|s| hold::names(s, &repo.slug, issue.number))
        {
            return Ok(MainCi::default());
        }
        let tests = issue
            .body
            .split_once("Failing tests:")
            .into_iter()
            .flat_map(|(_, list)| failing_tests(list))
            .collect();
        ci.workflows
            .insert(run.id, (run.workflow_id, run.event == "push"));
        ci.issues.insert(issue.number, (run.id, tests));
    }
    for run in gh.push_runs(&repo.slug, &repo.branch, None).await? {
        if run.failed() {
            ci.failed_runs.push(run.id);
            ci.workflows.insert(run.id, (run.workflow_id, true));
        }
        ci.pending |= !run.completed();
    }
    Ok(ci)
}

/// Once a break is matched, an edit to its report or an expired run isn't a closure.
pub(crate) async fn open_main_p0s(
    creds: &crate::github::GithubCredentials,
    repo: &crate::github::Repo,
) -> Result<BTreeSet<u64>> {
    Ok(Github::new(creds.clone())
        .open_with(&repo.slug, P0)
        .await?
        .into_iter()
        .filter(|issue| !has_label(&issue.labels, FLAKY))
        .map(|issue| issue.number)
        .collect())
}

/// The newest completed push of this workflow that wasn't cancelled, even on a busy default
/// branch, and whether it passed.
pub(crate) async fn completed_push(
    creds: &crate::github::GithubCredentials,
    repo: &crate::github::Repo,
    workflow: u64,
) -> Result<Option<(u64, bool)>> {
    Ok(Github::new(creds.clone())
        .push_runs(&repo.slug, &repo.branch, Some(workflow))
        .await?
        .first()
        .map(|run| (run.id, run.passed())))
}

/// The newest completed push of this workflow on the default branch, and whether it was
/// cancelled: a test may have failed in it before that.
pub(crate) async fn last_push(
    creds: &crate::github::GithubCredentials,
    repo: &crate::github::Repo,
    workflow: u64,
) -> Result<Option<(u64, bool)>> {
    Ok(Github::new(creds.clone())
        .last_push_run(&repo.slug, &repo.branch, workflow)
        .await?
        .map(|run| (run.id, run.cancelled())))
}

/// The failed jobs of the latest attempt of `run`, each with its id and name: none when GitHub
/// didn't list all its jobs, as another may have failed.
pub(crate) async fn all_failed_jobs(
    creds: &crate::github::GithubCredentials,
    repo: &str,
    run: u64,
) -> Result<Option<Vec<(u64, String)>>> {
    let (jobs, total) = Github::new(creds.clone()).jobs(repo, run).await?;
    let failed = jobs.iter().filter(|job| job.failed());
    let failed = failed.map(|job| (job.id, job.name.clone())).collect();
    Ok((jobs.len() as u64 >= total).then_some(failed))
}

pub(crate) async fn failed_run_jobs(
    creds: &crate::github::GithubCredentials,
    repo: &str,
    run: u64,
) -> Result<Vec<(u64, String)>> {
    let (jobs, _) = Github::new(creds.clone()).jobs(repo, run).await?;
    Ok(jobs
        .into_iter()
        .filter(github::Job::failed)
        .map(|j| (j.id, j.name))
        .collect())
}

/// The jobs of the latest attempt of `run`, each with its id, name and conclusion: all of them,
/// or an error.
pub(crate) async fn run_jobs(
    creds: &crate::github::GithubCredentials,
    repo: &str,
    run: u64,
) -> Result<Vec<(u64, String, Option<String>)>> {
    let (jobs, total) = Github::new(creds.clone()).jobs(repo, run).await?;
    anyhow::ensure!(
        jobs.len() as u64 >= total,
        "GitHub listed only {} of the {total} jobs of run {run}",
        jobs.len()
    );
    Ok(jobs
        .into_iter()
        .map(|j| (j.id, j.name, j.conclusion))
        .collect())
}

/// The jobs an issue's text says GitHub cancelled after they ran past its time limit (#3120):
/// each line that says [`PAST_TIME_LIMIT`] and that a line saying whether GitHub kept its log
/// follows (`GitHub kept its log: yes` or `no`). The job is the last plain name in backticks
/// before those words, if any, and its attempt the number after [`IN_ATTEMPT`] following them.
fn cancelled_jobs(body: &str) -> Vec<Cancelled> {
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let mut cancelled = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let Some(said) = line.find(PAST_TIME_LIMIT) else {
            continue;
        };
        let kept = lines[at + 1..]
            .iter()
            .find(|next| !next.is_empty())
            .and_then(|next| next.strip_prefix(KEPT_LOG))
            .map(|kept| kept.trim().trim_end_matches('.').to_ascii_lowercase());
        let log = match kept.as_deref() {
            Some("yes") => true,
            Some("no") => false,
            _ => continue,
        };
        let job = line[..said]
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|name| {
                !name.trim().is_empty()
                    && name.len() <= 100
                    && name.chars().all(|c| {
                        c.is_ascii_alphanumeric()
                            || matches!(c, ' ' | '_' | '-' | '.' | '/' | '(' | ')')
                    })
            })
            .last()
            .unwrap_or_default()
            .trim()
            .to_owned();
        let attempt = line[said + PAST_TIME_LIMIT.len()..]
            .strip_prefix(IN_ATTEMPT)
            .map(|rest| {
                rest.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            })
            .and_then(|digits| digits.parse().ok())
            .filter(|attempt| *attempt > 0);
        cancelled.push(Cancelled { job, log, attempt });
    }
    cancelled
}

/// Whether an issue's text says no other job failed than those GitHub cancelled past its time
/// limit: a line [`ONLY_CANCELLED`] alone (#3120).
fn only_cancelled(body: &str) -> bool {
    body.lines().any(|line| line.trim() == ONLY_CANCELLED)
}

/// The jobs GitHub cancelled after they ran past its time limit, in words: "`test` (GitHub kept
/// no log)".
fn cancelled_words(cancelled: &[Cancelled]) -> String {
    cancelled
        .iter()
        .map(|c| {
            let job = if c.job.is_empty() {
                "a job".to_owned()
            } else {
                format!("`{}`", c.job)
            };
            let log = if c.log { "kept its log" } else { "kept no log" };
            format!("{job} (GitHub {log})")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A commit hash as GitHub gives it, if it is one.
fn commit(sha: &str) -> Option<String> {
    (sha.len() >= 7 && sha.len() <= 64 && sha.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| sha.to_ascii_lowercase())
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// The repositories the boss links, each once, with its default branch and host:
/// `(owner/name, branch, host)`.
fn linked(profile: &Profile) -> Result<Vec<(String, String, String)>> {
    let repos = crate::github::RepoStore::load(&profile.repos_path())?;
    let mut linked: Vec<(String, String, String)> = Vec::new();
    for repo in repos.repos {
        if !linked
            .iter()
            .any(|(s, _, _)| s.eq_ignore_ascii_case(&repo.slug))
        {
            linked.push((repo.slug, repo.branch, repo.host));
        }
    }
    Ok(linked)
}

/// Whether Fix main first is on for `profile` (#2347): as its owner set it (`proofkin plans
/// fix-main-first on|off`, `PUT /api/plans/fix-main-first`), else only when its agent runs plans
/// for its owner ([`runs_plans`]): a worker leaves `P0` issues to its boss.
pub fn on(profile: &Profile) -> bool {
    profile
        .config
        .fix_main_first()
        .unwrap_or_else(|| runs_plans(profile))
}

/// Whether `profile`'s agent runs plans for its owner, as a boss does: it has squads, workers on
/// its allowlist that it delegates to, or plan runs of its own, which those Fix main first
/// started aren't. A worker has none of these. What can't be read counts as none.
pub fn runs_plans(profile: &Profile) -> bool {
    let squads = crate::plan::SquadStore::load(&profile.squads_path())
        .is_ok_and(|squads| !squads.squads.is_empty());
    squads || delegates(profile) || ran_plans(profile)
}

/// Whether `profile`'s allowlist has a worker it delegates to: a peer it doesn't let delegate to
/// it, by the grants its owner gave it (also while the peer is held), while no peer may delegate
/// to it. A boss allowlists its workers so, while a worker's allowlist lets its boss delegate to
/// it: a worker isn't a boss for the other peers it allowlists that may not delegate to it, as
/// `proofkin peers allow` adds them without `--delegate` (#2435).
fn delegates(profile: &Profile) -> bool {
    profile.trust().is_ok_and(|trust| {
        let peers: Vec<_> = trust
            .peers
            .iter()
            .filter_map(|peer| trust.unheld(&peer.id))
            .collect();
        !peers.is_empty() && peers.iter().all(|peer| !peer.can_delegate)
    })
}

/// Whether `profile` has plan runs of its own: one that waits or runs (kept for a restart), or
/// one saved with its plan's id (see [`crate::runs::RunRecord::plan`]), which a team run a lead
/// ran for another agent doesn't have. A run Fix main first started isn't one (#2435): its
/// progress and record say it came [`VIA`] it. Of the runs saved before they said so, those of
/// the plans `fix-main.json` keeps aren't either, nor the runs that resume them.
fn ran_plans(profile: &Profile) -> bool {
    #[derive(Deserialize)]
    struct Saved {
        #[serde(default)]
        plan: Option<u64>,
        #[serde(default)]
        via: Option<String>,
        #[serde(default)]
        resumes: Option<String>,
    }
    #[derive(Deserialize)]
    struct Going {
        #[serde(default)]
        run_id: String,
        #[serde(default)]
        via: Option<String>,
        #[serde(default)]
        resumes: Option<Resuming>,
    }
    #[derive(Deserialize)]
    struct Resuming {
        run: String,
    }
    let entries = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten();
    let read = |path: PathBuf| std::fs::read(path).ok();
    // The runs Fix main first started, by id.
    let mut fixing = State::load(profile)
        .map(|state| state.plan_runs())
        .unwrap_or_default();
    // Oldest first: a run comes after the run it resumes.
    let mut saved: Vec<(String, PathBuf)> = entries(profile.runs_dir())
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            )
        })
        .collect();
    saved.sort();
    for (id, dir) in saved {
        let Some(run) = read(dir.join("run.json"))
            .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
            .filter(|run| run.plan.is_some())
        else {
            continue;
        };
        let resumes_fix = run.resumes.is_some_and(|earlier| fixing.contains(&earlier));
        if !(run.via.as_deref() == Some(VIA) || resumes_fix || fixing.contains(&id)) {
            return true;
        }
        fixing.insert(id);
    }
    entries(profile.runs_in_progress_dir())
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|entry| read(entry.path()))
        .filter_map(|bytes| serde_json::from_slice::<Going>(&bytes).ok())
        .any(|run| {
            let resumes_fix = run
                .resumes
                .is_some_and(|earlier| fixing.contains(&earlier.run));
            !(run.via.as_deref() == Some(VIA) || resumes_fix || fixing.contains(&run.run_id))
        })
}

/// What a look did: whether to look again [`SOON`], what it couldn't do, and the repositories
/// it looked at, as `host/owner/name`, whose events wake it (see [`Wakes`]).
#[derive(Debug, Default)]
pub struct Looked {
    pub soon: bool,
    pub problems: Vec<String>,
    pub repos: Vec<String>,
}

/// One look (see the module's docs): the open `P0` issues of the repositories `profile` links
/// when Fix main first is on ([`on`]), each taken once by one of the owner's agents, triaged and
/// given its plan as far as it can go now; then the priority labels of the issues of the plans
/// that wait or run. With it off, the issues it took are no longer watched.
pub async fn look(profile: &Profile, boss: &dyn Boss) -> Result<Looked> {
    let mut state = State::load(profile)?;
    let acting = on(profile);
    if !acting && state.unwatch() {
        state.save(profile)?;
    }
    let repos = if acting { linked(profile)? } else { Vec::new() };
    let live = boss.plans();
    let mut looked = Looked {
        repos: (repos.iter())
            .map(|(slug, _, host)| format!("{host}/{slug}"))
            .collect(),
        ..Looked::default()
    };
    if repos.is_empty() && live.iter().all(|p| p.issues.is_empty()) {
        if !state.labeled.is_empty() {
            state.labeled.clear();
            state.save(profile)?;
        }
        return Ok(looked);
    }
    let gh = Github::new(profile.github()?.with_token().await?);
    let mut intake = Intake {
        profile,
        gh: &gh,
        boss,
        state,
        live,
        me: profile.identity()?.public(),
    };
    for (repo, branch, _) in &repos {
        if let Err(e) = intake.repo(repo, branch, &mut looked.problems).await {
            looked.problems.push(format!("{repo}: {e:#}"));
        }
    }
    if let Err(e) = intake.relabel(&mut looked.problems).await {
        looked.problems.push(format!("{e:#}"));
    }
    intake.save()?;
    looked.soon = intake.state.repos.values().any(|issues| {
        issues.issues.values().any(|t| {
            let rerun = t.verdict.is_none() && t.rerun.is_some();
            // A revert waits for the owner's answer, or for its plan to start.
            let revert = t
                .revert
                .as_ref()
                .is_some_and(|r| r.approved != Some(false) && r.plan.is_none());
            t.open && (rerun || revert)
        })
    });
    Ok(looked)
}

struct Intake<'a> {
    profile: &'a Profile,
    gh: &'a Github,
    boss: &'a dyn Boss,
    state: State,
    live: Vec<LivePlan>,
    /// This agent's endpoint id, which its take comments' markers name.
    me: EndpointId,
}

impl Intake<'_> {
    fn save(&self) -> Result<()> {
        self.state.save(self.profile)
    }

    fn taken(&self, repo: &str, number: u64) -> Option<Taken> {
        self.state
            .repos
            .get(&key(repo))?
            .issues
            .get(&number)
            .cloned()
    }

    /// Changes taken issue `number` of `repo` and saves it.
    fn change(&mut self, repo: &str, number: u64, change: impl FnOnce(&mut Taken)) -> Result<()> {
        if let Some(taken) = self
            .state
            .repos
            .get_mut(&key(repo))
            .and_then(|issues| issues.issues.get_mut(&number))
        {
            change(taken);
        }
        self.save()
    }

    fn audit(&self, event: FixMainEvent, repo: &str, number: u64, plan: Option<&PlanRef>) {
        self.audit_pull(event, repo, number, plan, None);
    }

    /// [`Intake::audit`], naming pull request `pull` of `repo` too.
    fn audit_pull(
        &self,
        event: FixMainEvent,
        repo: &str,
        number: u64,
        plan: Option<&PlanRef>,
        pull: Option<u64>,
    ) {
        AuditLog::new(self.profile.audit_path()).record_fix_main(FixMainRecord {
            ts_ms: 0,
            fix_main: event,
            repo: repo.to_owned(),
            issue: number,
            plan: plan.map(|p| p.plan),
            priority: plan.map(|p| p.priority),
            pull,
        });
        self.boss.audited();
    }

    fn live(&self, run: &str) -> bool {
        self.live.iter().any(|plan| plan.run == run)
    }

    /// The open `P0` issues of `repo`, whose default branch is `branch`: the new ones taken, each
    /// taken one as far as it can go.
    async fn repo(&mut self, repo: &str, branch: &str, problems: &mut Vec<String>) -> Result<()> {
        let open = self.gh.open_with(repo, P0).await?;
        let issues = self.state.repos.entry(key(repo)).or_default();
        for (number, taken) in &mut issues.issues {
            match open.iter().find(|issue| issue.number == *number) {
                Some(issue) => {
                    taken.open = true;
                    taken.labels.clone_from(&issue.labels);
                }
                None => taken.open = false,
            }
        }
        // Another agent's issue that closed, or lost its P0, is no one's to act on any more.
        issues
            .others
            .retain(|number, _| open.iter().any(|issue| issue.number == *number));
        let new: Vec<OpenIssue> = open
            .into_iter()
            .filter(|issue| !issues.issues.contains_key(&issue.number))
            .collect();
        self.save()?;
        for issue in &new {
            if let Err(e) = self.take(repo, branch, issue).await {
                problems.push(format!("{repo}#{}: {e:#}", issue.number));
            }
        }
        let numbers: Vec<u64> = self
            .state
            .repos
            .get(&key(repo))
            .map(|issues| issues.issues.keys().copied().collect())
            .unwrap_or_default();
        for number in numbers {
            if let Err(e) = self.advance(repo, number).await {
                problems.push(format!("{repo}#{number}: {e:#}"));
            }
        }
        Ok(())
    }

    /// Takes `issue` of `repo`, once, unless another agent of the owner took it and still acts
    /// on it (see [`takers`]): kept before anything else, then commented on, said in the feed and
    /// kept in the audit log. A person's issue is taken only when its author can push to `repo`
    /// (else it is left alone, and looked at again next time); it is triaged when it names a run
    /// of `repo` that failed on `branch`, the default branch, else it is urgent. An issue left to
    /// another agent is read until this agent knows what that agent found (see
    /// [`Intake::follow`]).
    async fn take(&mut self, repo: &str, branch: &str, issue: &OpenIssue) -> Result<()> {
        if self.left(repo, issue.number) {
            return self.follow(repo, issue).await;
        }
        let source = match run_named(&issue.body) {
            Some(run) if issue.bot => Source::Workflow { run },
            _ => {
                if !self.gh.can_push(repo, &issue.author).await? {
                    return Ok(());
                }
                Source::Person {
                    login: issue.author.clone(),
                    run: self
                        .gh
                        .failed_run(repo, branch, &issue.body)
                        .await?
                        .map(|r| r.id),
                }
            }
        };
        let (mine, over) = match self.claim(repo, issue.number).await? {
            Claim::Other(other) => {
                return self.leave(repo, issue.number, &issue.title, &issue.url, other, false);
            }
            Claim::Mine(mark) => (Some(mark), None),
            Claim::Idle(other) => (None, Some(other)),
            Claim::Free => (None, None),
        };
        let urgent = matches!(source, Source::Person { run: None, .. });
        let mut taken = Taken {
            title: issue.title.clone(),
            url: issue.url.clone(),
            taken_ms: now_ms(),
            source,
            open: true,
            labels: issue.labels.clone(),
            // Its take comment is this agent's already, as after its fix-main.json was lost.
            commented: mine.is_some(),
            verdict: urgent.then_some(Verdict::Urgent),
            answer: urgent
                .then(|| "a person opened it, labeled P0, naming no failed run on main".to_owned()),
            told: urgent,
            labeled: false,
            rerun: None,
            facts: Some(Break {
                tests: failing_tests(&issue.body).take(MAX_TESTS).collect(),
                ..Break::default()
            }),
            cancelled: cancelled_jobs(&issue.body),
            only_cancelled: only_cancelled(&issue.body),
            timed_out: timed_out::steps(&issue.body),
            only_timed_out: false,
            joined: None,
            fix: None,
            plan: None,
            dropped: false,
            problem: None,
            real_ms: None,
            revert: None,
            overdue_told: false,
            stuck_told: false,
            no_merge_told: false,
            resolved: false,
            comment: mine.as_ref().map(|mark| mark.comment),
            acted_ms: mine.as_ref().map(|mark| mark.updated_ms),
        };
        if let Source::Workflow { run } | Source::Person { run: Some(run), .. } = taken.source
            && taken.asks_jobs()
        {
            // For what it says as it takes the issue: the triage reads them again before its
            // verdict, so a failed read holds nothing back here.
            taken.only_timed_out = self
                .gh
                .fails_only_timed_out(repo, run, &taken)
                .await
                .unwrap_or(false);
        }
        let issues = self.state.repos.entry(key(repo)).or_default();
        issues.others.remove(&issue.number);
        issues.issues.insert(issue.number, taken);
        self.save()?;
        if mine.is_some() {
            return Ok(());
        }
        self.post_take(repo, issue.number, over).await
    }
}

impl Github {
    /// The run of `repo` that a person's issue text `body` names, if it failed on `branch`, the
    /// default branch: the break the issue shows, also once its failed jobs were re-run since
    /// (see [`Github::failed_attempt`]). None when it names none, or one GitHub doesn't have or
    /// that didn't fail there.
    async fn failed_run(&self, repo: &str, branch: &str, body: &str) -> Result<Option<Run>> {
        let Some(id) = run_of_repo_named(body, repo) else {
            return Ok(None);
        };
        let Some(run) = self
            .run_if_any(repo, id)
            .await?
            .filter(|run| run.branch == branch)
        else {
            return Ok(None);
        };
        Ok(self
            .failed_attempt(repo, &run, &cancelled_jobs(body))
            .await?
            .map(|_| run))
    }
}

impl Intake<'_> {
    /// Takes taken issue `number` of `repo` as far as it can go now, while this agent acts on it
    /// (see [`takers`]): its triage, its verdict told, and its plan drafted and started. Right
    /// before each act it can't take back, it reads again that it still holds the issue (see
    /// [`Intake::still_holds`]).
    async fn advance(&mut self, repo: &str, number: u64) -> Result<()> {
        if !self.holds(repo, number).await? {
            return Ok(());
        }
        let Some(taken) = self.taken(repo, number) else {
            return Ok(());
        };
        if taken.plan.is_some() {
            // A comment GitHub refuses fails the look, but holds back nothing else.
            let told = if taken.open {
                self.tell_followed(repo, number).await
            } else {
                Ok(())
            };
            // Its plan, or a later one, passed and main is green again: what is left of the
            // runs on it closes, and so does it (see [`resolved`]).
            if taken.verdict == Some(Verdict::Real)
                && !taken.resolved
                && self.resolve(repo, number, &taken).await?
            {
                return told;
            }
            // No fix merged within the limit: the boss proposes a revert, once its owner
            // approves it.
            if taken.open && taken.verdict == Some(Verdict::Real) {
                self.revert(repo, number).await?;
            }
            return told;
        }
        if taken.verdict.is_none() {
            if !taken.open {
                // Closed, or no longer P0, before its triage ended: nothing is left to do.
                return Ok(());
            }
            self.triage(repo, number).await?;
        }
        let Some(taken) = self.taken(repo, number) else {
            return Ok(());
        };
        let Some(verdict) = taken.verdict else {
            return Ok(());
        };
        if !taken.told {
            self.tell_verdict(repo, number, verdict).await?;
            if self.taken(repo, number).is_none() {
                // Another agent's take came first: the issue is left to that one.
                return Ok(());
            }
        }
        match verdict {
            Verdict::Flaky => {
                if !taken.labeled {
                    self.label_flaky(repo, number).await?;
                }
                self.plan(repo, number).await
            }
            // Closed as main recovered, or as GitHub's failure: nothing is left to do.
            Verdict::Recovered | Verdict::GithubFailure => Ok(()),
            Verdict::Real | Verdict::Urgent if !taken.open => Ok(()),
            // Urgent work, not a break of main: a plan of its own.
            Verdict::Urgent => self.plan(repo, number).await,
            Verdict::Real => {
                // What tries the fix of the plan it joined, once that one ended (#3851).
                let awaited = self.awaited(repo, number).await?;
                // An older pass closes nothing while a plan works on it.
                if self.other_plan(repo, number).await? {
                    return Ok(());
                }
                let trying = match &awaited {
                    Some(Awaited::Record) => return Ok(()),
                    Some(Awaited::Run(run)) => Some(run.id),
                    None => None,
                };
                // Main may have recovered since the triage (#2617): read it again first.
                if !self.still_failing(repo, number, trying).await? {
                    return Ok(());
                }
                let Some(taken) = self.taken(repo, number) else {
                    return Ok(());
                };
                if self.join(repo, number, &taken).await? {
                    return Ok(());
                }
                if let Some(Awaited::Run(run)) = awaited {
                    return self.tell_awaited(repo, number, &run).await;
                }
                self.plan(repo, number).await
            }
        }
    }

    /// Triages issue `number`, a workflow's or a person's about a run that failed on the
    /// default branch. An attempt of the run later than the one it failed on answers it,
    /// whoever started it (this agent, another or a person): once it ends, passed is flaky and
    /// failed is real; while it runs, the boss waits. Else main having recovered answers it (see
    /// [`recovered`]), or a newer run of its workflow that passed on its commit or an earlier
    /// one; else the run's failed jobs are re-run once, and the re-run answers it. GitHub
    /// refusing that re-run because one already runs is no verdict: that one answers. Before it
    /// calls the failure real, it reads main again: recovered since, the issue is recovered. An
    /// issue that reports only jobs GitHub cancelled after they ran past its time limit
    /// ([`Taken::githubs_only`]) that passes so is GitHub's failure, not flaky (#3120), and so is
    /// one that reports only steps that timed out (#4336).
    async fn triage(&mut self, repo: &str, number: u64) -> Result<()> {
        let Some(mut taken) = self.taken(repo, number) else {
            return Ok(());
        };
        let (Source::Workflow { run: id } | Source::Person { run: Some(id), .. }) = taken.source
        else {
            return Ok(());
        };
        let run = self.gh.run(repo, id).await?;
        // The attempt the run failed on: kept once its failed jobs were re-run, else as GitHub
        // says.
        let failed = match taken.rerun {
            Some(attempt) => Some(attempt),
            None => self.gh.failed_attempt(repo, &run, &taken.cancelled).await?,
        };
        // What main says now, once read (see [`Intake::main_now`]).
        let mut now: Option<MainNow> = None;
        let found = match failed {
            Some(attempt) if run.attempt > attempt => {
                if !run.completed() && taken.rerun.is_none() {
                    self.rerun_elsewhere(repo, number, &run, attempt)?;
                }
                run.completed().then(|| rerun_answer(&run))
            }
            // Its failed jobs were re-run, and GitHub doesn't show that attempt yet.
            _ if taken.rerun.is_some() => None,
            _ => {
                let read = now.insert(self.main_now(repo, &run).await?);
                if let Some(passed) = read.recovered() {
                    Some((Verdict::Recovered, recovered_answer(&run, passed)))
                } else if let Some(newer) = &read.passed_again {
                    Some((
                        Verdict::Flaky,
                        format!(
                            "a newer run of the {} workflow on {}, [run {}]({}), passed",
                            run.workflow, run.branch, newer.id, newer.url
                        ),
                    ))
                } else if failed == Some(run.attempt) {
                    self.rerun_once(repo, number, &run).await?
                } else {
                    // Its first attempt still runs, or none failed: it has no failed job to
                    // re-run.
                    None
                }
            }
        };
        let Some((mut verdict, mut answer)) = found else {
            return Ok(());
        };
        if verdict == Verdict::Flaky && taken.asks_jobs() {
            // Read again: a job may have failed since the boss took the issue.
            let attempt = failed.unwrap_or(run.attempt);
            taken.only_timed_out = self
                .gh
                .only_timed_out(repo, run.id, attempt, &taken)
                .await?;
        }
        if verdict == Verdict::Flaky && taken.githubs_only() {
            verdict = Verdict::GithubFailure;
        }
        let mut facts = taken.facts.clone().unwrap_or_default();
        facts.run = Some(run.id);
        facts.run_url = Some(run.url.clone());
        facts.commit = commit(&run.head_sha);
        if verdict == Verdict::Real && now.is_none() {
            now = Some(self.main_now(repo, &run).await?);
        }
        if let Some(read) = now.as_ref().filter(|_| verdict == Verdict::Real) {
            // Before calling it real, whoever re-ran it: main may have recovered since (#2617).
            match read.recovered() {
                Some(passed) => {
                    verdict = Verdict::Recovered;
                    answer = recovered_answer(&run, passed);
                }
                None => self.read_break(repo, read, &mut facts).await,
            }
        }
        if verdict == Verdict::Recovered {
            // The last pass is the run that shows main recovered.
            facts.passed = now
                .as_ref()
                .and_then(MainNow::recovered)
                .and_then(|passed| commit(&passed.head_sha));
        }
        self.change(repo, number, |t| {
            t.verdict = Some(verdict);
            t.answer = Some(answer);
            t.facts = Some(facts);
            t.only_timed_out = taken.only_timed_out;
            if verdict == Verdict::Real {
                t.real_ms = Some(now_ms());
            }
        })
    }
}

impl Github {
    /// [`Github::only_timed_out`] for the attempt run `run` of `repo` failed on, else its latest,
    /// as while the workflow that opened the issue still runs.
    async fn fails_only_timed_out(&self, repo: &str, run: u64, taken: &Taken) -> Result<bool> {
        let run = self.run(repo, run).await?;
        let failed = self.failed_attempt(repo, &run, &taken.cancelled).await?;
        self.only_timed_out(repo, run.id, failed.unwrap_or(run.attempt), taken)
            .await
    }
}

impl Intake<'_> {
    /// Re-runs the failed jobs of `run`, which failed on its latest attempt, for issue `number`,
    /// while this agent still holds it (see [`Intake::still_holds`]): its next attempt answers
    /// the triage once it ends, also when GitHub refuses the re-run because one that another
    /// agent or a person started already runs. A definitive refusal ([`Rerun::Refused`]) answers it
    /// now: a real break. Any other failure (a server error, a rate limit, a timeout, no
    /// connection) fails: the next look tries again, unless it finds the attempt GitHub started
    /// though its answer was lost.
    async fn rerun_once(
        &mut self,
        repo: &str,
        number: u64,
        run: &Run,
    ) -> Result<Option<(Verdict, String)>> {
        if !self.still_holds(repo, number).await? {
            return Ok(None);
        }
        match self.gh.rerun_once(repo, run).await? {
            Rerun::Started => {
                self.change(repo, number, |t| t.rerun = Some(run.attempt))?;
                let tell = self
                    .taken(repo, number)
                    .filter(Taken::githubs_only)
                    .map_or("a flaky test", |t| t.whose());
                self.boss.tell(
                    "info",
                    &format!(
                        "Fix main first: re-running the failed jobs of run {} of {repo} once, to \
                         tell {tell} from a real break ({repo}#{number}): {}",
                        run.id, run.url
                    ),
                );
                Ok(None)
            }
            Rerun::AlreadyRunning => {
                self.rerun_elsewhere(repo, number, run, run.attempt)?;
                Ok(None)
            }
            Rerun::Refused(why) => Ok(Some((
                Verdict::Real,
                format!(
                    "GitHub didn't re-run the failed jobs of [run {}]({}) ({why}), so the boss \
                     takes it as a real break",
                    run.id, run.url
                ),
            ))),
        }
    }

    /// Keeps that the failed jobs of `run`, which failed on attempt `failed`, are re-run by
    /// another agent or a person, whose attempt answers the triage of issue `number`, and says
    /// in the feed that the boss waits for it.
    fn rerun_elsewhere(&mut self, repo: &str, number: u64, run: &Run, failed: u32) -> Result<()> {
        self.change(repo, number, |t| t.rerun = Some(failed))?;
        self.boss.tell(
            "info",
            &format!(
                "Fix main first: run {} of {repo} is being re-run already, by another agent or a \
                 person, so the boss waits for that attempt's result to tell a flaky test from a \
                 real break ({repo}#{number}): {}",
                run.id, run.url
            ),
        );
        Ok(())
    }

    /// What `now` says of main's break into `facts`: the run main fails on and its commit, the
    /// last pass (the newest run of the workflow that passed before it, see [`MainNow`]), and the
    /// pull requests merged between; what couldn't be read is said in the feed.
    async fn read_break(&mut self, repo: &str, now: &MainNow, facts: &mut Break) {
        facts.run = Some(now.failed.id);
        facts.run_url = Some(now.failed.url.clone());
        facts.commit = commit(&now.failed.head_sha);
        facts.passed = None;
        facts.pulls = Vec::new();
        let Some(passed) = now.last_pass.as_ref().and_then(|r| commit(&r.head_sha)) else {
            return;
        };
        if let Some(failed) = &facts.commit {
            match self.gh.merged_between(repo, &passed, failed).await {
                Ok(pulls) => facts.pulls = pulls.into_iter().take(MAX_PULLS).collect(),
                Err(e) => self.boss.tell(
                    "warn",
                    &format!(
                        "Fix main first: couldn't read the pull requests merged into {repo} \
                         between {} and {}: {e:#}",
                        short(&passed),
                        short(failed)
                    ),
                ),
            }
        }
        facts.passed = Some(passed);
    }

    /// Says what the triage of issue `number` found: on the issue, in the feed and in the
    /// audit log, while this agent still holds the issue (see [`Intake::still_holds`]). A
    /// recovered issue, or GitHub's failure, is closed first.
    async fn tell_verdict(&mut self, repo: &str, number: u64, verdict: Verdict) -> Result<()> {
        let Some(taken) = self.taken(repo, number) else {
            return Ok(());
        };
        let answer = taken.answer.clone().unwrap_or_default();
        let (body, said, event) = match verdict {
            Verdict::Flaky => (
                format!(
                    "**Flaky**: {answer}, with no change, so main isn't broken. The boss labels \
                     this issue `{FLAKY}`, removes `{P0}`, and drafts a plan at priority high \
                     that makes each failing test deterministic."
                ),
                format!("Fix main first: {repo}#{number} is flaky: {answer}"),
                FixMainEvent::Flaky,
            ),
            Verdict::Real => (
                format!(
                    "{REAL}{answer}. Main is broken. The boss drafts an urgent plan: its first \
                     step finds which merge broke main{}, then it fixes the break forward.",
                    taken.facts.as_ref().map(range_words).unwrap_or_default()
                ),
                format!("Fix main first: {repo}#{number} is a real break of main: {answer}"),
                FixMainEvent::Real,
            ),
            // Said as it was taken (see [`will_do`]).
            Verdict::Urgent => return self.change(repo, number, |t| t.told = true),
            Verdict::Recovered => (
                format!(
                    "{RECOVERED}{answer}. Main has recovered, so the boss closes this issue as \
                     recovered: it drafts no plan and holds no merge."
                ),
                format!(
                    "Fix main first: main of {repo} has recovered, so the boss closed \
                     {repo}#{number}, drafting no plan and holding no merge: {answer}"
                ),
                FixMainEvent::Recovered,
            ),
            Verdict::GithubFailure => (
                format!(
                    "{GITHUBS}{answer}, with no change. {}{}, and no test failed, so main isn't \
                     broken{}. The boss closes this issue: it drafts no plan and labels nothing \
                     `{FLAKY}`.",
                    if taken.cancelled.is_empty() {
                        "The "
                    } else {
                        ""
                    },
                    taken.githubs_words(),
                    if taken.timed_out.is_empty() {
                        String::new()
                    } else {
                        format!(": it was {}", taken.whose())
                    }
                ),
                format!(
                    "Fix main first: {repo}#{number} was {}, not the tests', so the boss closed \
                     it, drafting no plan: {answer}",
                    taken.whose()
                ),
                FixMainEvent::GithubFailure,
            ),
        };
        // Another agent's take may have come first, listed late: that one tells.
        if !self.still_holds(repo, number).await? {
            return Ok(());
        }
        if matches!(verdict, Verdict::Recovered | Verdict::GithubFailure) {
            self.close_recovered(repo, number).await?;
        }
        self.gh.comment(repo, number, &body).await?;
        self.change(repo, number, |t| t.told = true)?;
        self.boss.tell("info", &said);
        self.audit(event, repo, number, None);
        Ok(())
    }

    /// Labels flaky issue `number` `flaky` and removes its `P0` (gone already is as good).
    async fn label_flaky(&mut self, repo: &str, number: u64) -> Result<()> {
        self.gh.add_label(repo, number, FLAKY).await?;
        if let Err(e) = self.gh.remove_label(repo, number, P0).await
            && !format!("{e:#}").contains("Label does not exist")
        {
            return Err(e);
        }
        self.change(repo, number, |t| {
            t.labeled = true;
            t.open = false;
            t.labels.retain(|l| !l.eq_ignore_ascii_case(P0));
            if !has_label(&t.labels, FLAKY) {
                t.labels.push(FLAKY.to_owned());
            }
        })
    }

    /// Whether real issue `number` waits for the plan of another real issue of `repo`, which
    /// fixes main's break and takes this failure into account (one plan per break): said on
    /// both issues once. False once that plan has ended: this issue gets a plan of its own, once
    /// no run that tries that plan's fix is awaited (see [`merged_fix`]).
    async fn join(&mut self, repo: &str, number: u64, taken: &Taken) -> Result<bool> {
        let fixing = self.state.repos.get(&key(repo)).and_then(|issues| {
            issues.issues.iter().find_map(|(other, t)| {
                let plan = t.plan.as_ref()?;
                (*other != number && t.verdict == Some(Verdict::Real) && self.live(&plan.run))
                    .then_some((*other, plan.plan))
            })
        });
        let Some((other, plan)) = fixing else {
            if taken.joined.is_some() {
                self.change(repo, number, |t| t.joined = None)?;
            }
            return Ok(false);
        };
        if taken.joined == Some(other) {
            return Ok(true);
        }
        let run = match &taken.source {
            Source::Workflow { run } | Source::Person { run: Some(run), .. } => {
                format!(", run {run}")
            }
            Source::Person { run: None, .. } => String::new(),
        };
        self.gh
            .comment(
                repo,
                other,
                &format!(
                    "Main failed again: #{number}{run}. The plan for this issue (plan {plan}) \
                     takes it into account: read #{number} too."
                ),
            )
            .await?;
        self.gh
            .comment(
                repo,
                number,
                &format!(
                    "Main is already failing (#{other}): the boss's plan {plan} fixes that break \
                     and takes this failure into account, so it starts no other plan. This issue \
                     gets a plan of its own only if it is still open once that plan ends."
                ),
            )
            .await?;
        self.change(repo, number, |t| t.joined = Some(other))?;
        self.boss.tell(
            "info",
            &format!(
                "Fix main first: {repo}#{number} starts no other plan: plan {plan}, for \
                 {repo}#{other}, fixes main's break and takes it into account"
            ),
        );
        self.audit(FixMainEvent::Joined, repo, number, None);
        Ok(true)
    }

    /// Whether a plan that waits or runs on this agent works on issue `number` already, whoever
    /// started it (#3851): the boss starts no other, says so on the issue once, and follows
    /// that plan as the issue's from then on, never changing it. The plans are read again: one
    /// may have started since the look did. It is kept before the issue says so: the plan may
    /// have ended by the time GitHub takes the comment.
    async fn other_plan(&mut self, repo: &str, number: u64) -> Result<bool> {
        let live = self.boss.plans();
        let Some(other) = live.into_iter().find(|plan| plan.works_on(repo, number)) else {
            return Ok(false);
        };
        let plan = other.plan;
        let followed = PlanRef {
            plan,
            run: other.run.clone(),
            priority: other.priority,
            followed: true,
            untold: true,
        };
        self.change(repo, number, |t| {
            t.plan = Some(followed.clone());
            t.joined = None;
            t.problem = None;
        })?;
        self.boss.tell(
            "info",
            &format!(
                "Fix main first: {repo}#{number} starts no other plan: plan {plan} works on it \
                 already"
            ),
        );
        self.audit(FixMainEvent::Joined, repo, number, Some(&followed));
        if !self.live(&other.run) {
            self.live.push(other);
        }
        self.tell_followed(repo, number).await?;
        Ok(true)
    }

    /// Says on issue `number`, unless it says so already, that the boss follows another plan as
    /// the issue's (see [`Intake::other_plan`]).
    async fn tell_followed(&mut self, repo: &str, number: u64) -> Result<()> {
        let Some(plan) = self
            .taken(repo, number)
            .and_then(|taken| taken.plan)
            .filter(|plan| plan.untold)
        else {
            return Ok(());
        };
        let (works, starts) = if self.live(&plan.run) {
            ("works", "starts")
        } else {
            ("worked", "started")
        };
        self.gh
            .comment(
                repo,
                number,
                &format!(
                    "Plan {} (run {}) {works} on this already: Fix main first {starts} no other \
                     plan.",
                    plan.plan, plan.run
                ),
            )
            .await?;
        self.change(repo, number, |t| {
            if let Some(plan) = &mut t.plan {
                plan.untold = false;
            }
        })
    }

    /// Why issue `number`, read again, asks for no plan any more (#3851), if so: it was closed,
    /// or its `P0` was taken off, which the boss does itself to a flaky one. It holds no merge
    /// from then on.
    async fn gone(&mut self, repo: &str, number: u64) -> Result<Option<&'static str>> {
        let now = self.gh.issue(repo, number).await?;
        let flaky = self
            .taken(repo, number)
            .is_some_and(|t| t.verdict == Some(Verdict::Flaky));
        let gone = if !now.open {
            "was closed"
        } else if !flaky && !has_label(&now.labels, P0) {
            "lost its `P0` label"
        } else {
            return Ok(None);
        };
        self.change(repo, number, |t| {
            t.open = false;
            t.labels = now.labels;
        })?;
        Ok(Some(gone))
    }

    /// Whether a plan drafted for issue `number` was dropped ([`Taken::dropped`]) and the issue
    /// still asks for none. Open and labeled `P0` again, it may get one from now on.
    async fn stays_dropped(&mut self, repo: &str, number: u64) -> Result<bool> {
        let Some(taken) = self.taken(repo, number).filter(|t| t.dropped) else {
            return Ok(false);
        };
        // GitHub's list may still have it for a moment: the issue itself says.
        if !taken.open || self.gone(repo, number).await?.is_some() {
            return Ok(true);
        }
        self.change(repo, number, |t| t.dropped = false)?;
        Ok(false)
    }

    /// Says once, in the feed and on issue `number`, that the drafted plan `what` ("its plan")
    /// doesn't start: the issue `why` ("was closed") meanwhile. The comment comes last: when
    /// GitHub refuses it, the feed and the audit log still say why.
    async fn drop_plan(&mut self, repo: &str, number: u64, what: &str, why: &str) -> Result<()> {
        self.change(repo, number, |t| {
            t.dropped = true;
            t.problem = None;
        })?;
        self.boss.tell(
            "info",
            &format!(
                "Fix main first: {repo}#{number} {why} while {what} was drafted: the boss \
                 starts no plan for it"
            ),
        );
        self.audit(FixMainEvent::Dropped, repo, number, None);
        self.gh
            .comment(
                repo,
                number,
                &format!(
                    "This issue {why} while the boss drafted {what}: Fix main first starts no \
                     plan for it. Open and labeled `{P0}` again, it gets one."
                ),
            )
            .await
    }

    /// How a draft names issue `number` of `repo`, which this looks for on the profile's GitHub
    /// host, whatever host the linked tracker is on.
    fn draft_issue(&self, repo: &str, number: u64) -> NamedIssue {
        let host = crate::tracker::github_host(self.profile)
            .unwrap_or_else(|_| crate::profile::DEFAULT_GITHUB_HOST.to_owned());
        crate::tracker::named_on(self.profile, &host, repo, number)
    }

    /// Drafts and starts the plan of issue `number`, at its verdict's priority, while this agent
    /// still holds the issue (see [`Intake::still_holds`]), it still asks for one (see
    /// [`Intake::gone`]), no other plan works on it (see [`Intake::other_plan`]) and, for a real
    /// one, no run tries a merged fix (see [`merged_fix`]) and main still fails, each read again
    /// right before the start; a draft, a read of what it waits for (see [`Intake::unheld`]) or a
    /// start that fails is said once, and tried again [`RETRY_MS`] later, but a failed read of the
    /// issue or of who holds it fails the look, and the next one tries again.
    async fn plan(&mut self, repo: &str, number: u64) -> Result<()> {
        let Some(taken) = self.taken(repo, number) else {
            return Ok(());
        };
        if self.stays_dropped(repo, number).await? || self.other_plan(repo, number).await? {
            return Ok(());
        }
        if taken
            .problem
            .as_ref()
            .is_some_and(|p| now_ms().saturating_sub(p.at_ms) < RETRY_MS)
        {
            return Ok(());
        }
        let Some((goal, priority)) = goal(repo, number, &taken) else {
            return Ok(());
        };
        let ask = crate::plan_draft::Ask {
            goal: Some(goal),
            issue: Some(crate::plan_draft::Subject::Issue(
                self.draft_issue(repo, number),
            )),
            ..crate::plan_draft::Ask::default()
        };
        let (text, left_out) = match self.boss.draft(ask).await {
            Ok(text) => {
                let (text, left_out) = match self.unheld(repo, &text).await {
                    Ok(unheld) => unheld,
                    Err(e) => {
                        return self.failed(repo, number, "read what its plan waits for", &e);
                    }
                };
                let text = self.placed(repo, number, diagnosis_unapplied(&text), &left_out);
                (crate::plan::with_priority(&text, priority), left_out)
            }
            Err(e) => return self.failed(repo, number, "draft its plan", &e),
        };
        let text = match (taken.verdict, taken.facts.as_ref().and_then(|f| f.run)) {
            (Some(Verdict::Real), Some(run)) => {
                let ux = evidence::ux_check(&taken.title);
                let mut found = evidence::gather(self.gh, repo, run, ux).await;
                if !taken.timed_out.is_empty() {
                    found.timed_out = Some(timed_out::words(&taken.timed_out));
                }
                evidence::insert(&text, &found).unwrap_or_else(|| {
                    self.boss.tell(
                        "warn",
                        &format!(
                            "Fix main first: the plan for {repo}#{number} starts without the \
                             evidence of run {run}: the boss couldn't put it under a step of the \
                             drafted plan"
                        ),
                    );
                    text
                })
            }
            _ => text,
        };
        let text = crate::plan::with_priority(&text, priority);
        if !self.still_holds(repo, number).await? {
            return Ok(());
        }
        if let Some(why) = self.gone(repo, number).await? {
            return self.drop_plan(repo, number, "its plan", why).await;
        }
        if self.other_plan(repo, number).await? {
            return Ok(());
        }
        if taken.verdict == Some(Verdict::Real) {
            let awaited = match self.awaited(repo, number).await? {
                Some(Awaited::Record) => return Ok(()),
                Some(Awaited::Run(run)) => Some(run),
                None => None,
            };
            let trying = awaited.as_ref().map(|run| run.id);
            if !self.still_failing(repo, number, trying).await? {
                return Ok(());
            }
            if let Some(run) = awaited {
                return self.tell_awaited(repo, number, &run).await;
            }
        }
        let (plan, run) = match self.boss.start(text).await {
            Ok(started) => started,
            Err(e) => return self.failed(repo, number, "start its plan", &e),
        };
        let started = PlanRef {
            plan,
            run: run.clone(),
            priority,
            followed: false,
            untold: false,
        };
        let label = Priority::of_labels(&taken.labels).map(|(_, p)| p);
        self.state.labeled.insert(
            run.clone(),
            Labeled {
                repo: repo.to_owned(),
                issue: number,
                priority: label,
            },
        );
        self.live.push(LivePlan {
            plan,
            run: run.clone(),
            priority,
            issues: vec![(repo.to_owned(), number)],
        });
        self.change(repo, number, |t| {
            t.plan = Some(started.clone());
            t.problem = None;
        })?;
        self.boss.tell(
            "info",
            &format!(
                "Fix main first: started plan {plan} at priority {priority} for {repo}#{number}"
            ),
        );
        self.audit(FixMainEvent::Planned, repo, number, Some(&started));
        self.gh
            .comment(
                repo,
                number,
                &format!(
                    "The boss started plan {plan} (run {run}) at priority {priority} for this \
                     issue: its pull request closes it.{left_out}"
                ),
            )
            .await
    }

    /// Drafted plan `text` for an issue of `repo` as it starts, waiting for no plan, pull request
    /// or overlapping work (#4938, see [`placing::unheld`]), and what to add to the comment that
    /// says it started: what was left out, if anything. GitHub says which of the numbers it waits
    /// for are pull requests: a failed read counts as a failed draft (see [`Intake::failed`]), so
    /// that no look drafts the plan again while GitHub refuses it.
    async fn unheld(&self, repo: &str, text: &str) -> Result<(String, String)> {
        let named = placing::waited_for(text);
        let mut pulls = Vec::new();
        let mut tracker = None;
        if !named.is_empty() {
            let plan = Plan::parse_lines(text).0;
            let members = self.boss.members().unwrap_or_default();
            let repos = crate::tracker::work_repositories(
                self.profile,
                &plan,
                &members.peers,
                &members.squads,
            );
            tracker = crate::tracker::plans_tracker(self.profile, &plan, &repos)?;
        }
        // A bare number is of the plans' tracker repository.
        let bare = tracker.as_ref().map_or(repo, |on| on.slug.as_str());
        for issue in named {
            let on = issue.repo().unwrap_or(bare);
            if github::is_pull(self.profile, tracker.as_ref(), on, issue.number()).await? {
                pulls.push(issue);
            }
        }
        let mut unheld = placing::unheld(text, |issue| pulls.contains(issue));
        if !bare.eq_ignore_ascii_case(repo) {
            unheld.name_in(bare);
        }
        let said = unheld.note().map(|note| format!(" {note}"));
        Ok((unheld.starting(), said.unwrap_or_default()))
    }

    /// Drafted plan `text` for issue `number` with its steps placed off this machine while work
    /// is kept off it (see [`placing`]), or as drafted, which the feed says, when it can't be.
    /// Its description keeps `left_out`, as [`Intake::unheld`] gave it.
    fn placed(&self, repo: &str, number: u64, text: String, left_out: &str) -> String {
        let Some(members) = self.boss.members() else {
            return text;
        };
        placing::place(&text, left_out.trim_start(), &members, self.profile).unwrap_or_else(|| {
            self.boss.tell(
                "warn",
                &format!(
                    "Fix main first: the plan for {repo}#{number} starts with its steps where \
                     the draft puts them, though work is kept off this machine: the boss \
                     couldn't place them elsewhere"
                ),
            );
            text
        })
    }

    /// Keeps why the boss couldn't `what` for issue `number`, and says it in the feed unless it
    /// said the same last time; it tries again [`RETRY_MS`] later.
    fn failed(&mut self, repo: &str, number: u64, what: &str, e: &anyhow::Error) -> Result<()> {
        let text = format!(
            "couldn't {what}: {}",
            crate::runs::one_line(&format!("{e:#}"))
        );
        let again = self
            .taken(repo, number)
            .and_then(|t| t.problem)
            .is_some_and(|p| p.text == text);
        if !again {
            self.boss.tell(
                "warn",
                &format!(
                    "Fix main first: {repo}#{number}: {text}. The boss tries again in {} minutes.",
                    RETRY_MS / 60_000
                ),
            );
        }
        let at_ms = now_ms();
        self.change(repo, number, |t| t.problem = Some(Problem { text, at_ms }))
    }

    /// The priority labels of the issues of the plans that wait or run: a plan whose issue's
    /// priority label changed since the last look takes its priority, which the feed says. Not
    /// one the boss follows as an issue's plan, which it never changes (#3851).
    async fn relabel(&mut self, problems: &mut Vec<String>) -> Result<()> {
        let live: Vec<LivePlan> = self.live.clone();
        self.state
            .labeled
            .retain(|run, _| live.iter().any(|plan| &plan.run == run));
        let followed: Vec<String> = self
            .state
            .repos
            .values()
            .flat_map(|issues| issues.issues.values())
            .filter_map(|taken| taken.plan.as_ref())
            .filter(|plan| plan.followed)
            .map(|plan| plan.run.clone())
            .collect();
        for plan in live.iter().filter(|plan| !followed.contains(&plan.run)) {
            let Some((repo, number)) = plan.issues.first().cloned() else {
                continue;
            };
            let issue = match self.gh.issue(&repo, number).await {
                Ok(issue) => issue,
                Err(e) => {
                    problems.push(format!("{repo}#{number}: {e:#}"));
                    continue;
                }
            };
            let labeled = Priority::of_labels(&issue.labels);
            let now = labeled.map(|(_, priority)| priority);
            let was = self.state.labeled.insert(
                plan.run.clone(),
                Labeled {
                    repo: repo.clone(),
                    issue: number,
                    priority: now,
                },
            );
            let Some(was) = was else {
                continue;
            };
            let (Some((label, to)), true) = (labeled, was.priority != now) else {
                continue;
            };
            let label = label.to_ascii_uppercase();
            let by = format!("the label {label} of issue {repo}#{number}");
            if let Some(before) = self.boss.set_priority(plan.plan, to, &by) {
                self.boss.tell(
                    "info",
                    &format!(
                        "Plan {}'s priority is now {to} (was {before}): issue {repo}#{number} \
                         is labeled {label} now",
                        plan.plan
                    ),
                );
            }
        }
        Ok(())
    }
}

/// What `run`'s latest attempt, which ended after a re-run of its failed jobs, answers: passed,
/// the issue is flaky; else it is a real break.
fn rerun_answer(run: &Run) -> (Verdict, String) {
    let (verdict, how) = if run.passed() {
        (Verdict::Flaky, "passed")
    } else {
        (Verdict::Real, "failed again")
    };
    let answer = format!(
        "the re-run of the failed jobs of [run {}]({}) {how} (attempt {})",
        run.id, run.url, run.attempt
    );
    (verdict, answer)
}

/// What the boss says it will do with `taken`, as it takes it.
fn will_do(taken: &Taken) -> String {
    let triage = |run: u64| {
        if taken.githubs_only() {
            return format!(
                "it re-runs the failed jobs of run {run} once, unless a newer run of that \
                 workflow already passed or someone else re-ran them: {}, and no test failed. \
                 Passed, it closes this issue as {}, with no `{FLAKY}` label and no plan. Failed \
                 again, it drafts an urgent plan that finds the merge that broke main and fixes \
                 it forward.",
                taken.githubs_words(),
                taken.whose()
            );
        }
        format!(
            "it re-runs the failed jobs of run {run} once, unless a newer run of that workflow \
             already passed or someone else re-ran them, to tell a flaky test from a real break. \
             Flaky, it labels this issue `{FLAKY}` and drafts a plan at priority high to make \
             the failing tests deterministic. Real, it drafts an urgent plan that finds the \
             merge that broke main and fixes it forward."
        )
    };
    match &taken.source {
        Source::Workflow { run } => triage(*run),
        Source::Person { run: Some(run), .. } => format!(
            "a person opened it with P0 about run {run}, which failed on main, so {}",
            triage(*run)
        ),
        Source::Person { run: None, .. } => "a person opened it with P0, naming no failed run on \
             main, so it skips the triage and drafts an urgent plan to fix it. Main isn't shown \
             failing, so it holds no merge."
            .to_owned(),
    }
}

/// The range a real break's first step searches, in words: " among the 2 pull requests merged
/// between abc and def".
fn range_words(facts: &Break) -> String {
    match (&facts.passed, &facts.commit) {
        (Some(passed), Some(failed)) => format!(
            " among the {} pull request{} merged between {} (the last pass) and {}",
            facts.pulls.len(),
            if facts.pulls.len() == 1 { "" } else { "s" },
            short(passed),
            short(failed)
        ),
        _ => String::new(),
    }
}

/// The goal of the plan for `taken`, issue `number` of `repo`, and its priority; none before
/// its triage ends. Its words are the boss's and what it checked of GitHub's: test ids, commit
/// hashes, numbers and the plain names of steps that timed out, never the rest of the issue's
/// text, which the drafter reads as external content.
fn goal(repo: &str, number: u64, taken: &Taken) -> Option<(String, Priority)> {
    let issue = format!("{repo}#{number}");
    let facts = taken.facts.clone().unwrap_or_default();
    let hung = taken.verdict == Some(Verdict::Real) && !taken.timed_out.is_empty();
    let tests = if facts.tests.is_empty() && hung {
        format!(
            "the issue names none, but says {}: find what hangs or became slow there. Its run \
             shows what else failed, if anything did",
            timed_out::words(&taken.timed_out)
        )
    } else if facts.tests.is_empty() {
        "the issue and its run name them".to_owned()
    } else {
        let mut named = String::new();
        for (at, test) in facts.tests.iter().enumerate() {
            if named.len() + test.len() > MAX_TESTS_CHARS {
                named += &format!(" and {} more (see the issue)", facts.tests.len() - at);
                break;
            }
            if at > 0 {
                named += ", ";
            }
            named += &format!("`{test}`");
        }
        named
    };
    let closes = format!(
        "Put issue={issue} on the step that makes the fix, so its pull request's Closes names \
         {issue}. {NO_WAITS}"
    );
    let comments = format!(
        "Every step reads the comments of {issue} first: the workflows comment each new failure \
         on main there, and the plan takes it into account."
    );
    let failed = match (&facts.commit, facts.run) {
        (Some(sha), Some(run)) => format!("at commit {sha} (run {run})"),
        (Some(sha), None) => format!("at commit {sha}"),
        (None, Some(run)) => format!("in run {run}"),
        (None, None) => "on main".to_owned(),
    };
    match taken.verdict? {
        Verdict::Recovered | Verdict::GithubFailure => None,
        Verdict::Flaky => Some((
            format!(
                "Make the failing tests of issue {issue} deterministic. They failed on main \
                 {failed} and passed when run again with no change: they are flaky.\n\
                 - Failing tests: {tests}.\n\
                 For each test, find why it fails without a change: a race, a lost wake-up, a \
                 hang, an order between tests or state they share. Reproduce it (run it many \
                 times, under load) and fix that cause, in the test or in the code it tests. \
                 Never raise a timeout or add a retry to make it pass. {closes}"
            ),
            Priority::High,
        )),
        Verdict::Urgent => Some((
            format!(
                "Fix issue {issue} first: a person labeled it P0 (fix it first: main failing, a \
                 release or the boss blocked). Do its work directly. {closes} {comments}"
            ),
            Priority::Urgent,
        )),
        Verdict::Real => {
            let passed = facts
                .passed
                .as_deref()
                .map_or_else(|| "not found".to_owned(), str::to_owned);
            let pulls = if facts.pulls.is_empty() {
                "none found".to_owned()
            } else {
                facts
                    .pulls
                    .iter()
                    .map(|n| format!("#{n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            Some((
                format!(
                    "Fix main of {repo} first: issue {issue} says main is failing, and \
                     re-running its failed jobs failed again, so it is a real break.\n\
                     - Failing tests: {tests}.\n\
                     - The failing commit: {}.\n\
                     - The last commit main passed on: {passed}.\n\
                     - The pull requests merged between: {pulls}.\n\
                     The plan's first step finds which merge broke main: it tests the merges in \
                     that range, running the failing tests at each (halving the range when there \
                     are many), and says which pull request broke it and why, ending its result \
                     with the line `{}#N`, N that pull request's number. If no merge caused \
                     the failure, say `No merge broke main` and why on that line instead. \
                     Name that step find. \
                     Steps can't run gh: the boss adds the failing jobs, the ends of their logs \
                     and, for the UX check, its failing screens to find's text. Then the plan \
                     fixes the break forward, on main, in a pull request. Don't revert a pull \
                     request: a revert is the owner's to decide. {closes} {comments}",
                    facts.commit.as_deref().unwrap_or("not known"),
                    revert::BROKE_MAIN,
                ),
                Priority::Urgent,
            ))
        }
    }
}

/// Drafted plan `text` with its report-only steps, such as a diagnosis told to change no files,
/// left out of every `apply=` (#2615): a step after one keeps its `after`, so it gets the
/// diagnosis's result, but builds on no patch the diagnosis never makes, which would fail the
/// run. A later step keeps `apply=` on the repair whose change it needs. The text as drafted
/// when it doesn't parse, applies no report-only step, or wouldn't parse after the change.
fn diagnosis_unapplied(text: &str) -> String {
    let Ok(plan) = crate::plan::Plan::parse(text) else {
        return text.to_owned();
    };
    let reports: BTreeSet<&str> = plan
        .steps
        .iter()
        .filter(|step| crate::plan::reports_only(step))
        .map(|step| step.id.as_str())
        .collect();
    let applying = |id: &str| {
        plan.steps
            .iter()
            .find(|step| step.id == id && step.apply.iter().any(|a| reports.contains(a.as_str())))
    };
    let mut changed = false;
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let step = line
            .split_whitespace()
            .next()
            .filter(|_| !line.starts_with(char::is_whitespace))
            .and_then(applying);
        let Some(step) = step else {
            lines.push(line.to_owned());
            continue;
        };
        // The step's `apply=` option: the first word that names what it parsed to.
        let mut at = 0;
        let mut option = None;
        for word in line.split_whitespace() {
            let start = at + line[at..].find(word).unwrap_or(0);
            at = start + word.len();
            let named = word.strip_prefix("apply=").is_some_and(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .eq(step.apply.iter().map(String::as_str))
            });
            if named {
                option = Some((start, at));
                break;
            }
        }
        let Some((start, end)) = option else {
            lines.push(line.to_owned());
            continue;
        };
        let kept: Vec<&str> = step
            .apply
            .iter()
            .map(String::as_str)
            .filter(|a| !reports.contains(a))
            .collect();
        let rewritten = if kept.is_empty() {
            format!("{}{}", line[..start].trim_end(), &line[end..])
        } else {
            format!("{}apply={}{}", &line[..start], kept.join(","), &line[end..])
        };
        lines.push(rewritten);
        changed = true;
    }
    if !changed {
        return text.to_owned();
    }
    let mut written = lines.join("\n");
    if text.ends_with('\n') {
        written.push('\n');
    }
    if crate::plan::Plan::parse(&written).is_err() {
        return text.to_owned();
    }
    written
}

#[cfg(test)]
mod tests {
    use super::github::refused;
    use super::*;

    /// Issue #3120: a job counts as cancelled past GitHub's time limit only on a line saying so
    /// that a line saying whether GitHub kept its log follows, of the attempt the line names, if
    /// any. An issue without those words, or without that line, names none, and is triaged as
    /// before. Only the line "No other job failed." says no other job failed.
    #[test]
    fn only_a_time_limit_line_followed_by_whether_github_kept_its_log_names_a_cancelled_job() {
        let body = "CI failed: [ci run](https://github.com/acme/app/actions/runs/100).\n\n\
                    The `test` job was cancelled after running past its time limit.\n\
                    GitHub kept its log: no\n\n\
                    Job `windows / test-windows (part 3)` was cancelled after running past its \
                    time limit in attempt 2.\n\nGitHub kept its log: yes\n";
        assert_eq!(
            cancelled_jobs(body),
            [
                Cancelled {
                    job: "test".into(),
                    log: false,
                    attempt: None,
                },
                Cancelled {
                    job: "windows / test-windows (part 3)".into(),
                    log: true,
                    attempt: Some(2),
                },
            ]
        );
        let named = &cancelled_jobs(body)[1];
        assert!(named.of_attempt(2) && !named.of_attempt(1));
        assert!(cancelled_jobs(body)[0].of_attempt(1));
        assert!(!only_cancelled(body));
        assert!(only_cancelled(&format!("{body}\n No other job failed. \n")));
        assert!(!only_cancelled(&format!(
            "{body}\nNo other job failed, but one did.\n"
        )));
        assert_eq!(
            cancelled_words(&cancelled_jobs(body)),
            "`test` (GitHub kept no log), `windows / test-windows (part 3)` (GitHub kept its log)"
        );
        let unnamed = "A job was cancelled after running past its time limit.\n\
                       GitHub kept its log: no";
        assert_eq!(
            cancelled_words(&cancelled_jobs(unnamed)),
            "a job (GitHub kept no log)"
        );
        for without in [
            "CI failed. Its jobs: `test` failure, `image` success.\n\nFailing tests:\n\n- `a`\n",
            "CI failed. Its jobs: `test` cancelled, `image` success.\n",
            "The `test` job was cancelled after running past its time limit.\n",
            "The `test` job was cancelled after running past its time limit.\nIts log: no\n",
            "The `test` job was cancelled after running past its time limit.\n\
             GitHub kept its log: maybe\n",
        ] {
            assert_eq!(cancelled_jobs(without), [], "{without}");
        }
    }

    /// Issue #3120: the words report-failure writes, through scripts/ci_cancelled.py, are the
    /// ones Fix main first reads: the same phrase and the attempt, then the line saying whether
    /// GitHub kept the job's log, and the line saying no other job failed, so an issue the
    /// script fills names the job it cancelled, its attempt, and whether it was all.
    #[test]
    fn the_cancelled_jobs_script_writes_the_words_fix_main_first_reads() {
        let script = include_str!("../scripts/ci_cancelled.py").replace("\r\n", "\n");
        assert!(
            script.contains(&format!("\nPHRASE = \"{PAST_TIME_LIMIT}\"\n")),
            "{script}"
        );
        assert!(
            script.contains(&format!("\nONLY = \"{ONLY_CANCELLED}\"\n")),
            "{script}"
        );
        let line = format!(
            "f\"Job `{{job.get('name')}}` was {{PHRASE}}{IN_ATTEMPT}{{attempt}}.\\n\"\n                \
             f\"{KEPT_LOG} {{kept}}\""
        );
        assert!(script.contains(&line), "{line}\n{script}");
        assert!(script.contains("kept = \"yes\" if log_kept(repo, job) else \"no\""));
        assert!(script.contains("print(\"\\n\\n\".join(found + [ONLY] if only else found))"));
        let written = format!(
            "Job `test` was {PAST_TIME_LIMIT} in attempt 1.\nGitHub kept its log: no\n\n\
             Job `test-windows (part 2)` was {PAST_TIME_LIMIT} in attempt 12.\n\
             GitHub kept its log: yes\n\n{ONLY_CANCELLED}"
        );
        assert_eq!(
            cancelled_jobs(&written),
            [
                Cancelled {
                    job: "test".into(),
                    log: false,
                    attempt: Some(1),
                },
                Cancelled {
                    job: "test-windows (part 2)".into(),
                    log: true,
                    attempt: Some(12),
                },
            ]
        );
        assert!(only_cancelled(&written));
    }

    /// Issue #2435: of GitHub's failures of a re-run, as the GitHub CLI reports them, only an
    /// HTTP 4xx other than a rate limit's refuses it for good. A server error, a rate limit, a
    /// timeout or a failed connection may pass, or hide a re-run GitHub started.
    #[test]
    fn only_a_4xx_other_than_a_rate_limit_refuses_a_rerun_for_good() {
        let said = |message: &str, status: u16| {
            format!(
                "POST repos/acme/app/actions/runs/100/rerun-failed-jobs: {message} ({message} \
                 (HTTP {status}))"
            )
        };
        for refusal in [
            said("Resource not accessible by integration", 403),
            said("Not Found", 404),
            said("Unable to retry this workflow run", 422),
        ] {
            assert!(refused(&refusal), "{refusal}");
        }
        for passing in [
            said("Bad Gateway", 502),
            said("Server Error", 500),
            said("API rate limit exceeded for user ID 1.", 403),
            said("You have exceeded a secondary rate limit.", 403),
            said("Too Many Requests", 429),
            "GitHub didn't answer within 30s".to_owned(),
            "POST repos/acme/app/actions/runs/100/rerun-failed-jobs: the GitHub CLI failed: error \
             connecting to api.github.com"
                .to_owned(),
        ] {
            assert!(!refused(&passing), "{passing}");
        }
    }

    /// Issue #4938: every drafted plan's goal says what the plan doesn't wait for, and still fits
    /// what a drafter takes with as many failing tests and merged pull requests as it names.
    #[test]
    fn every_goal_says_what_the_plan_does_not_wait_for_and_fits_the_drafter() {
        let tests: Vec<String> = (0..60)
            .map(|n| format!("agents::tests::{}_{n}", "a_long_name".repeat(4)))
            .collect();
        for verdict in ["flaky", "urgent", "real"] {
            let taken: Taken = serde_json::from_value(serde_json::json!({
                "title": "CI is failing on main",
                "url": "https://github.com/acme/app/issues/7",
                "taken_ms": 1,
                "source": { "by": "workflow", "run": 100 },
                "verdict": verdict,
                "facts": {
                    "tests": &tests[..MAX_TESTS],
                    "run": 12_345_678_901_u64,
                    "commit": "b".repeat(40),
                    "passed": "a".repeat(40),
                    "pulls": (100_000..100_000 + MAX_PULLS as u64).collect::<Vec<_>>(),
                },
            }))
            .unwrap();
            let (goal, _) = goal("a-long-organization/a-long-repository", 123_456, &taken).unwrap();
            assert!(goal.contains(NO_WAITS), "{goal}");
            let chars = goal.chars().count();
            assert!(chars <= crate::plan_draft::MAX_GOAL, "{verdict}: {chars}");
        }
    }

    /// A Fix main first draft whose `find` step only diagnoses (it changes no files), as plan
    /// 2193 of #2615 was drafted: `fix` applies its work, so the run failed when `find` made none.
    const DRAFTED: &str = "// Fix main of acme/app first\n\
        kind: bug\n\
        find #dev:app effort=high Find which merge broke main: test the merges between abc1234 \
        and def5678, running the failing tests at each. Diagnose the failure and change no \
        files. End with the line `Broke main: #N`.\n\
        fix after find #dev:app apply=find verify=test issue=#7 Fix the break forward, on main, \
        as find's result says.\n\
        \x20 Run the failing tests again before you finish.\n\
        review after fix #dev:app apply=fix verify=test Review the fix against the goal, and fix \
        what it finds\n\
        ship after review pr #dev:app\n";

    fn step<'a>(plan: &'a crate::plan::Plan, id: &str) -> &'a crate::plan::Step {
        plan.steps.iter().find(|s| s.id == id).unwrap()
    }

    /// #2615: the repair runs after the read-only diagnosis, so it gets its result, but applies
    /// none of its work; the rest of each line stays as drafted.
    #[test]
    fn a_fix_after_a_report_only_diagnosis_runs_after_it_without_applying_it() {
        let text = diagnosis_unapplied(DRAFTED);
        let fix = text.lines().find(|l| l.starts_with("fix ")).unwrap();
        assert_eq!(
            fix,
            "fix after find #dev:app verify=test issue=#7 Fix the break forward, on main, as \
             find's result says."
        );
        assert!(text.contains("\n  Run the failing tests again before you finish.\n"));
        let plan = crate::plan::Plan::parse(&text).unwrap();
        assert_eq!(step(&plan, "fix").after, ["find"]);
        assert!(plan.steps.iter().all(|s| !s.apply.contains(&"find".into())));
        let find = DRAFTED.lines().find(|l| l.starts_with("find ")).unwrap();
        assert!(text.contains(find), "find's text stays as drafted");
        // A diagnosis that changes files makes the work the fix builds on: that stays applied.
        let editing = DRAFTED.replace("Diagnose the failure and change no files.", "Fix it.");
        assert_eq!(diagnosis_unapplied(&editing), editing);
    }

    /// #2615: the review still applies the fix, and the pull request opens the review's branch,
    /// which carries the fix's patch, never the diagnosis's. A review that only reports keeps
    /// its `apply=` too (#2531's handling).
    #[test]
    fn the_review_and_pull_request_after_the_fix_still_carry_its_patch() {
        let plan = crate::plan::Plan::parse(&diagnosis_unapplied(DRAFTED)).unwrap();
        assert_eq!(step(&plan, "review").apply, ["fix"]);
        let ship = step(&plan, "ship");
        let sources: Vec<&str> = crate::plan::pr_branch_sources(&plan, ship)
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(sources, ["review"]);
        assert!(
            crate::plan::pr_sources(&plan, ship)
                .iter()
                .all(|s| s.id != "find"),
            "the diagnosis makes no work for the pull request"
        );
        let reporting = DRAFTED.replace(
            "Review the fix against the goal, and fix what it finds",
            "Review the fix and change nothing",
        );
        let plan = crate::plan::Plan::parse(&diagnosis_unapplied(&reporting)).unwrap();
        assert_eq!(step(&plan, "review").apply, ["fix"]);
    }

    /// #2615: the drafted plan without `apply=find` passes the plan check: the pull request
    /// step sees one branch with all the work, the review's, not the diagnosis's beside it.
    #[test]
    fn a_draft_that_no_longer_applies_its_diagnosis_passes_the_plan_check() {
        let text = diagnosis_unapplied(DRAFTED);
        assert_ne!(text, DRAFTED);
        if let Err(e) = crate::plan::Plan::parse(&text) {
            panic!("{e:#}\n{text}");
        }
        assert!(text.ends_with('\n'));
    }
}
