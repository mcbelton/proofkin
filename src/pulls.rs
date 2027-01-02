//! Pull request steps: `pr @peer:folder` in a plan (see [`crate::plan`]). The agent that
//! holds a linked repository's clone opens the pull request from the branch the steps
//! before it committed to, with the commit's signed proof, the plan's sign-offs before it
//! and the issues the work is for, asks its reviewers (those who signed off, or those the
//! step names) to review it, and follows it until it is merged or closed. Its owner
//! allows this per folder (`proofkin share pull-requests`): the branch is pushed and the
//! pull request opened with the owner's GitHub account, and only from a task branch whose
//! signed record this agent made for the peer that asks.
//!
//! The repository is on GitHub or on Azure Repos, picked by its host: [`ProfilePulls`] and
//! the boss's [`MergeHost`] do the same on each, through gh or through az (see
//! [`crate::azure_repos`]).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::process::Command;

use crate::azure_repos::AzureRepos;
use crate::evidence::{Evidence, EvidenceKind};
use crate::github::jobs::{Call, HeadJobs, Job};
use crate::github::{
    BatchBuild, BranchUpdate, CloneUpdate, GithubCredentials, JobRerun, LabeledChecks,
    PlanMergeCheck, Repo, ReviewPull, TaskBase, UnattendedPull, UnattendedSeen,
};
use crate::llm::Provider;
use crate::profile::Profile;
use crate::protocol::ReadyPullRequest;
use crate::repo_account::{Cli, RepoHost};
use crate::tracker::Api;
use retry::PullRef;
use reviews::DeclineAnswer;

pub mod approval_need;
pub(crate) mod approval_read;
pub mod approvals;
pub mod body;
pub(crate) mod ci;
pub(crate) mod claims;
mod closing;
mod copilot;
pub(crate) mod maintenance;
pub mod merge_rules;
pub mod peer_approve;
pub mod peer_review;
pub(crate) mod reruns;
pub mod retry;
mod review_lines;
pub(crate) mod review_records;
pub(crate) mod reviews;
pub(crate) mod round_model;
pub(crate) mod skill_sizes;
pub use ci::{CiLog, FailedCheck, LogWait};
pub use copilot::CopilotReview;
pub use reviews::ReviewThreads;

/// How often an open pull request's state is asked of GitHub while its repository's GitHub
/// event subscription is down (#2522): while it is up, a step looks every 5 to 10 minutes (see
/// [`PullRequests::poll_every`]).
pub const POLL: Duration = crate::github_events::LOOK_DOWN;

/// The GitHub events about its pull request that wake a pull request step (#2522), which then
/// reads its state, checks and threads at once. `pull_request.edited` is for a base edited.
pub const STEP_EVENTS: &[&str] = &[
    "check_suite.completed",
    "check_run.completed",
    "workflow_run.completed",
    "pull_request.synchronize",
    "pull_request.closed",
    "pull_request.reopened",
    "pull_request.ready_for_review",
    "pull_request.edited",
    "pull_request_review",
    "pull_request_review_comment",
    "pull_request_review_thread",
];

/// How long a pull request step that links its run's Azure Boards work item (#1891) goes
/// between checks of the link while no branch policy waits for it: each check is an az call.
pub(crate) const WORK_ITEM_CHECK: Duration = Duration::from_secs(10 * 60);

/// How long a pull request step, and the boss before it merges one, wait for GitHub to
/// start a check on a head before leaving the merge to a person.
pub const CHECKS_START_WAIT: Duration = Duration::from_secs(30 * 60);

/// What a pull request step waits for while GitHub reports no CI check on its clean head.
pub(crate) const CHECKS_TO_START: &str = "GitHub checks to start";
/// What a pull request step waits for while GitHub says its merge is `BLOCKED`, when the base
/// branch's rules don't say which rule blocks it (#2496).
pub(crate) const BLOCKED_WAIT: &str = "GitHub's required reviews or checks";

/// How the comment that attaches the signed record of the checks a pull request step's
/// agent ran without CI ends, before the head they ran on (#1153).
pub(crate) const WITHOUT_CI_MARKER: &str = "<!-- proofkin-checks-without-ci: ";

const STATUS_CONTEXT: &str = "proofkin";

/// How the boss waits for CI on a ready head before it merges: it asks GitHub again
/// `every` so often, for `up_to` in all.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChecksWait {
    pub every: Duration,
    pub up_to: Duration,
}

impl Default for ChecksWait {
    fn default() -> Self {
        Self {
            every: Duration::from_secs(30),
            up_to: CHECKS_START_WAIT,
        }
    }
}

/// The check that runs the claims gate: every test must be named in a claim in the claims
/// files (`evidence/claims.json` and `evidence/claims/*.json`).
pub(crate) const CLAIMS_CHECK: &str = "claims";

/// Whether a pull request's checks include the claims gate: its folder defines a
/// [`CLAIMS_CHECK`] (`checks`), or the repository checked out in `dir` has
/// `evidence/claims.json` or an `evidence/claims/` folder of claims files.
pub(crate) fn has_claims_gate(dir: &Path, checks: &BTreeMap<String, String>) -> bool {
    let evidence = dir.join("evidence");
    checks.contains_key(CLAIMS_CHECK)
        || evidence.join("claims.json").is_file()
        || evidence.join("claims").is_dir()
}

/// Whether a pull request's CI runs its checks rather than this worker: the plan left some of
/// the work's checks to that CI, as its `checks: ci` does (`left_to_ci`, from the work's
/// signed record), or the repository checked out in `dir` keeps plan conventions that say
/// `checks: ci` (see [`crate::plan::conventions`]). Conventions that can't be read count as
/// none here: the plan drafter reports them.
pub(crate) fn checks_run_in_ci(dir: &Path, left_to_ci: &[String]) -> bool {
    !left_to_ci.is_empty()
        || crate::plan::conventions::Conventions::read(dir)
            .ok()
            .flatten()
            .is_some_and(|conventions| conventions.checks == Some(crate::profile::PlanChecks::Ci))
}

/// What a review round's or CI fix's model is told about this worker's checks. With the
/// claims gate (`gate`), a test it adds must be named in a claim, and when the claims check
/// is `offered` through the model's `run_check` tool, it runs that check before finishing.
/// Where the pull request's CI runs its checks (`in_ci`, see [`checks_run_in_ci`]), it runs
/// only the tests it adds or changes, by name, and leaves to that CI a test that fails only
/// in a parallel run on this worker (#1583).
pub(crate) fn check_guidance(gate: bool, offered: bool, in_ci: bool) -> String {
    let mut guidance = crate::evidence::WORKER_CHECK_GUIDANCE.to_owned();
    if in_ci {
        guidance += " Run the checks and, by name, only the tests you add or change, never \
                      whole test files: the pull request's CI runs the whole suite. A test \
                      that fails only in a parallel run on this worker, and passes when run \
                      alone, isn't evidence against your fix: note it in your reply, leave it \
                      to the pull request's CI, and don't change unrelated tests for it.";
    }
    if gate {
        guidance += " A test you add must be named in a claim in the claims files, or the \
                      claims gate fails: put new claims in a file of their own in \
                      evidence/claims/ when the repository has that folder.";
        if offered {
            guidance += &format!(
                " Run the `{CLAIMS_CHECK}` check with the `{}` tool before you finish.",
                crate::checks_mcp::TOOL
            );
        }
    }
    guidance
}

/// `wait` in words: whole seconds under a minute, else whole minutes, rounded up.
pub(crate) fn duration_words(wait: Duration) -> String {
    let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    let (n, unit) = match seconds {
        0..=59 => (seconds, "second"),
        _ => (seconds.div_ceil(60), "minute"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// The state of Proofkin's informational commit status during pull request maintenance.
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CommitStatus {
    Pending,
    Success,
    Failure,
}

/// What a pull request step asks the folder's agent for (see [`crate::llm::LlmTask`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestAsk {
    /// The task branch the work is on (`p2p/...`).
    pub branch: String,
    /// Its head commit, as the signed record of the step that made it has it: the pull
    /// request carries exactly that work.
    pub commit: String,
    /// The pull request's title.
    pub title: String,
    /// The plan's sign-offs before it, as their approvers signed them: the pull request
    /// lists those that check out (see [`SignOff::checks_out`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signoffs: Vec<SignOff>,
    /// The GitHub accounts, and Azure DevOps users (see [`azure_reviewer`]), asked to review it
    /// when it is opened (see [`crate::plan::Step::reviewers`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviewers: Vec<String>,
    /// Whether to leave the branch as it is when GitHub reports a conflict.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub update_off: bool,
    /// Whether to leave review comments for people to address.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub comments_off: bool,
    /// Whether to leave failing required checks for people to fix.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ci_off: bool,
    /// Whether to leave the pull request's CI running on a head that conflicts with its
    /// base, instead of cancelling it (the boss's `plans cancel-ci-on-conflict off`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ci_cancel_off: bool,
    /// Open as a draft and mark it ready for review once the draft's work is ready.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draft: bool,
    /// The labels added to it once it is opened (see [`crate::plan::Step::labels`]), so that a
    /// workflow that runs on a label runs before the merge; a failed check run from one gets
    /// a CI-fix round, as a failed required check does (#1646). Agents before
    /// [`LABELS_SINCE`] ignore them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// The requester's local profile name, which can differ from its name on the allowlist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_profile: Option<String>,
    /// Follow this PR only; never push the original branch or open a pull request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover: Option<Box<PullTakeover>>,
    /// The boss that asked merges it on its own once it's green (`plan_merge auto`, and the
    /// step doesn't say `merge=owner`): the step says so instead of leaving it to a person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub boss_merges: bool,
    /// When people are asked for the approvals it lacks: after peers, or never (#1128).
    #[serde(default, skip_serializing_if = "approvals::PeopleAsk::is_now")]
    pub people: approvals::PeopleAsk,
    /// The GitHub account of the person who asks for it, as their agent knows it: its
    /// review rounds act on that account's comments (#1213). Older bosses don't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester_github: Option<String>,
    /// The boss that asks has **Ask Copilot to review each pull request** on: the step asks
    /// Copilot as if its agent's own switch were on, when the boss is its owner's own peer
    /// (#1282). Agents before [`COPILOT_ASK_SINCE`] ignore it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copilot_review: bool,
    /// The Azure Boards work item of a run tracked there that the pull request links (#1891):
    /// the step's Task, else the run's work item. On Azure Repos the step links the pull
    /// request to it when it opens it, and again if the link goes missing, so a branch policy
    /// that checks for linked work items passes; on GitHub its description names it (`AB#N`)
    /// for the Azure Boards app to link. Agents before [`WORK_ITEM_SINCE`] ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_item: Option<crate::plan::NamedWorkItem>,
    /// The pull requests its plan takes over (`supersedes:`, #2529), as `#N` (of the folder's
    /// repository) or `owner/repo#N`: its description names them. The boss closes those still
    /// open once it merges. Agents before [`SUPERSEDES_SINCE`] ignore it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
    /// The boss's own lessons pull request (#2816), which the step repairs on its branch: its
    /// failed CI and review threads, never its lessons. Bosses send it only to their owner's
    /// own peers at [`LESSONS_REPAIR_SINCE`] or later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lessons: Option<Box<LessonsRepair>>,
    /// The description the plan's last model step wrote (#4643), as its result has it (see
    /// [`body::section`]): the pull request's starts with it, redacted and filtered by the agent
    /// that opens it, else with the repository's template. Agents before [`DESCRIPTION_SINCE`]
    /// ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// A lessons pull request the boss asks its owner's own peer to repair (#2816): the step
/// follows it on its branch, from the head the boss verified, as it follows a pull request it
/// takes over, with its CI-fix and review rounds; it changes only `file`'s Lessons section, and
/// adds no lesson there (the boss merges only the lines it proposed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonsRepair {
    pub pull: retry::PullRef,
    /// The development skill's file it changes, from the repository's top.
    pub file: String,
    /// The pull request's head the boss verified when it assigned the repair.
    pub head: String,
    /// Which of the boss's repair rounds of it this is, from 1.
    pub round: u32,
    /// Its lessons the boss still proposes in it (none it rejected): the worker pushes a
    /// round only when each line the round removes or adds is one of theirs
    /// ([`crate::repo_lessons::repair_refusal`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lessons: Vec<crate::repo_lessons::Lesson>,
    /// It is a compaction, and `lessons` are the lines it rewrote, as they are at `head`: a
    /// round may change only those exact lines (#4460,
    /// [`crate::repo_lessons::compaction_repair_refusal`]). Older workers ignore it; the boss
    /// checks what they push the same way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exact: bool,
    /// Why the worker refused to push its last round's change, as it said after
    /// [`LESSONS_REFUSED`] (#3032), such as which lesson line broke which rule: the round's
    /// model is told it, so it doesn't make the same mistake. None once a round pushed, and
    /// from bosses before #3032.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refusal: Option<String>,
    /// Its owner asked for this round now, with Address now on its row (#3188): as Address
    /// review comments does for a pull request step (#1388), it addresses every open review
    /// thread its rounds act on, those an earlier round tried included. Workers before #3188
    /// ignore it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asked: bool,
}

/// The words of the button a pull request step's card shows to ask the step for another round
/// (`ui/app/25-first-steps.js`): the step's statuses name it with these words (#2979).
pub const TRY_ANOTHER_ROUND: &str = "Try another round";

/// How a worker's lessons repair that refused its round's change says why, after
/// [`LESSONS_BLOCKED`] (#3032): the boss tells the next round the rest.
pub const LESSONS_REFUSED: &str = "its round's change wasn't pushed: ";

/// How a worker's lessons repair that stopped on a rule starts its error (#2816): a round's
/// change out of scope, a head that moved or a person's edit, or what needs a person. The boss
/// records the rest of the error as the repair's blocker.
pub const LESSONS_BLOCKED: &str = "lessons repair blocked: ";

/// How a worker's lessons repair whose round ended waiting for a person says so (#2816), such
/// as on a review thread it declined: then the head it waits at, and why. The boss leaves the
/// pull request to its owner until someone pushes to it.
const LESSONS_WAITS: &str = "lessons repair waits for a person at ";

/// What a worker's lessons repair round that waits for a person says when another round would
/// act on nothing (#3188), instead of offering one.
pub const LESSONS_NOTHING: &str = "another round would act on nothing: it has no open review \
     thread, failed check or conflict left that its rounds act on";

/// How a worker's lessons repair round that waits for a person says it acted on nothing
/// (#3188), before why it waits ([`lessons_waits`]): it ran no round, pushed nothing and posted
/// nothing, so the boss counts it as none of the repair's rounds. Bosses before #3188 show it
/// as part of why it waits.
const LESSONS_IDLE: &str = "its round acted on nothing: ";

/// What a lessons repair's round that waits for a person at `head`, because of `why`, answers;
/// `idle`: it acted on nothing ([`LESSONS_IDLE`]).
pub fn lessons_waits(head: &str, why: &str, idle: bool) -> String {
    let idle = if idle { LESSONS_IDLE } else { "" };
    format!("{LESSONS_WAITS}{head}: {idle}{why}")
}

/// Whether a lessons repair round's reason to wait for a person, `why`, as
/// [`lessons_waited`] reads it, says the round acted on nothing (#3188), and the reason
/// without that.
pub fn lessons_idle(why: &str) -> (bool, &str) {
    match why.strip_prefix(LESSONS_IDLE) {
        Some(rest) => (true, rest),
        None => (false, why),
    }
}

/// The head and the reason of a lessons repair's round that waits for a person, as `said`
/// says them ([`lessons_waits`]); None when it doesn't.
pub fn lessons_waited(said: &str) -> Option<(&str, &str)> {
    let at = said.find(LESSONS_WAITS)?;
    let (head, why) = said[at + LESSONS_WAITS.len()..].split_once(": ")?;
    let full = matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit());
    full.then_some((head, why))
}

/// How a worker's lessons repair round that ends ready says it acted on nothing (#3188), after
/// what it says of the ready head ([`lessons_ready`]), then the head it was sent from: it ran no
/// round, pushed nothing and posted nothing, so the boss counts it as none of the repair's
/// rounds. Bosses before #3188 show it as part of what the round ended on.
const LESSONS_READY_IDLE: &str = " Its round acted on nothing at ";

/// What a lessons repair's round that ends with its pull request ready to merge at `head`
/// answers; `idle`: it acted on nothing ([`LESSONS_READY_IDLE`]).
pub fn lessons_ready(head: &str, idle: bool) -> String {
    let short: String = head.chars().take(12).collect();
    let mut said = format!(
        "Its head `{short}` is ready to merge; the boss checks its lessons again and merges it \
         as the repository's merge setting says."
    );
    if idle {
        said.push_str(&format!(
            "{LESSONS_READY_IDLE}{head}, so it used up none of the repair's rounds."
        ));
    }
    said
}

/// The head at which a lessons repair's round that ended ready acted on nothing, as `said`
/// says it ([`lessons_ready`]); None when it doesn't.
pub fn lessons_ready_idle(said: &str) -> Option<&str> {
    let at = said.find(LESSONS_READY_IDLE)?;
    let (head, _) = said[at + LESSONS_READY_IDLE.len()..].split_once(',')?;
    let full = matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit());
    full.then_some(head)
}

/// The first release whose pull request steps repair the boss's lessons pull requests
/// ([`PullRequestAsk::lessons`], #2816).
pub const LESSONS_REPAIR_SINCE: &str = "0.56.22";

/// The first release whose pull request steps ask Copilot on their boss's switch
/// ([`PullRequestAsk::copilot_review`]).
pub const COPILOT_ASK_SINCE: &str = "0.55.2";

/// The first release whose pull request steps add the labels they are asked for
/// ([`PullRequestAsk::labels`]).
pub const LABELS_SINCE: &str = "0.56.6";

/// The first release whose pull request steps link their run's Azure Boards work item
/// ([`PullRequestAsk::work_item`]).
pub const WORK_ITEM_SINCE: &str = "0.56.12";

/// The first release whose pull request steps name the pull requests their plan supersedes
/// ([`PullRequestAsk::supersedes`]).
pub const SUPERSEDES_SINCE: &str = "0.56.19";

/// The first release whose pull request steps start the description with the one their plan
/// wrote, else with the repository's template ([`PullRequestAsk::description`]).
pub const DESCRIPTION_SINCE: &str = "0.56.46";

/// The first release that takes over an owner's round with what a try of it changed
/// ([`MovedRound::pending`] with [`MovedRound::patch`], #4476): older ones drop the changes.
pub const KEPT_REQUEST_SINCE: &str = "0.56.44";

/// The most superseded pull requests a description names.
const MAX_SUPERSEDED: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullTakeover {
    pub pull: retry::PullRef,
    pub signed: Evidence,
    pub from: String,
    pub why: String,
    /// The review or CI-fix round `from` was in when the step moved (#1600): the peer that
    /// takes the pull request over goes on with it rather than starting that round over.
    /// Older peers ignore it, and start the round over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<Box<MovedRound>>,
    /// The endpoint ids of the agents that followed it before, as the boss knows them: a
    /// policy refusal one of them signed on a review thread still holds, though the agent
    /// that takes over signs with its own key. Older peers ignore it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workers: Vec<String>,
}

/// An owner's request still waiting for its first slot when the worker stopped (#3962).
/// Never forward file grants from the stopped worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoundRequest {
    AddressReviews,
    GrantedReviews,
    RetryReviews,
    RetryCi,
    RetryUpdate,
}

impl RoundRequest {
    /// Retry is a single button. The worker knows which kind of round took it.
    pub(crate) fn allows(self, returned: Self) -> bool {
        match self {
            Self::AddressReviews | Self::GrantedReviews => self == returned,
            Self::RetryReviews | Self::RetryCi | Self::RetryUpdate => matches!(
                returned,
                Self::RetryReviews | Self::RetryCi | Self::RetryUpdate
            ),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::AddressReviews | Self::GrantedReviews => "Address review comments",
            Self::RetryReviews | Self::RetryCi | Self::RetryUpdate => "Try another round",
        }
    }

    pub(crate) fn refusal(self, peer: &crate::agent::PeerInfo) -> Option<String> {
        const SINCE: &str = "0.56.41";
        let why = if self == Self::GrantedReviews {
            "file permissions belong to the original worker".to_owned()
        } else if peer
            .version
            .as_deref()
            .and_then(|v| v.parse::<crate::upgrade::Version>().ok())
            .is_none_or(|v| v < SINCE.parse().expect("release version"))
        {
            format!("{} needs Proofkin v{SINCE} or later", peer.name)
        } else if peer.capabilities.is_empty() {
            format!("{} serves no model provider", peer.name)
        } else {
            return None;
        };
        Some(format!("{} couldn't be carried over: {why}", self.name()))
    }
}

/// A review or CI-fix round a pull request step's peer stopped because its owner moved the
/// step (#1600): which round it was, what it changed and hadn't committed, and its model's
/// answer once its model had finished. The peer hands it on with the stopped task's result,
/// and the boss with the takeover ([`PullTakeover::round`]): the peer the step moves to
/// applies the changes in that round on the same head, and runs the round's checks on them,
/// without its model when the answer came with them, rather than starting the round over.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedRound {
    /// No worktree yet: the stopped peer returns the request instead of a patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<RoundRequest>,
    /// The boss has no record of asking the stopped peer for `pending`, such as after it
    /// restarted: the next peer doesn't run it, and its card says so. Set by the boss.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unmatched: bool,
    /// The pull request's head the round worked on.
    pub head: String,
    /// The failed check a CI fix fixed; none for a review round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// The review threads a review round addressed, by their latest comments' ids, sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<String>,
    /// What it changed and hadn't committed, as a binary patch from the commit it worked on:
    /// the head, with the base merged in when the round merged it first.
    pub patch: String,
    /// What its model answered, once it had finished: the round's checks ran on its work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// The model that answered and its provider, for the trailers of the round's commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<crate::llm::Provider>,
    /// How often its model went on after its comments changed: the peer that goes on with it
    /// has only the rest of the round's limit (#4181). Older peers leave it out.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub continued: usize,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl MovedRound {
    /// Why `peer` can't go on with it: its release would take its owner's request over and drop
    /// what the round changed (see [`KEPT_REQUEST_SINCE`]).
    pub(crate) fn refusal(&self, peer: &crate::agent::PeerInfo) -> Option<String> {
        let both = self.pending.is_some() && !self.unmatched && !self.patch.is_empty();
        let known = peer.version.is_some() && !peer.older_than(KEPT_REQUEST_SINCE);
        (both && !known).then(|| needs_kept_request(&peer.name))
    }
}

/// Why member `peer`, on a release before [`KEPT_REQUEST_SINCE`], can't take over an owner's
/// round that changed something.
pub(crate) fn needs_kept_request(peer: &str) -> String {
    format!("{peer} needs Proofkin v{KEPT_REQUEST_SINCE} or later to go on with its changes")
}

impl PullRequestAsk {
    /// The round it goes on with from the peer it takes the pull request over from, if any.
    pub(crate) fn carried_round(&self) -> Option<&MovedRound> {
        self.takeover.as_ref()?.round.as_deref()
    }

    /// The agents whose signed records on its pull request count: `worker`, which follows it
    /// now, then those the boss says followed it before.
    pub(crate) fn workers(&self, worker: iroh::EndpointId) -> Vec<iroh::EndpointId> {
        let mut workers = vec![worker];
        for id in self.takeover.iter().flat_map(|takeover| &takeover.workers) {
            if let Ok(id) = id.parse()
                && !workers.contains(&id)
            {
                workers.push(id);
            }
        }
        workers
    }
}

/// How a step's note says its peer runs a release that doesn't do what the boss asked of its
/// pull request. It can come after a takeover's note ([`without_takeover`]).
pub(crate) const COPILOT_NOT_ASKED: &str = "Copilot wasn't asked to review on your setting";
pub(crate) const WORK_ITEM_NOT_LINKED: &str =
    "its pull request won't be linked to its Azure Boards work item";

const FOLLOWS_AGAIN: &str = "following the open pull request again";
const TOOK_OVER: &str = "took over the pull request from";
const ASKED_AGAIN: &str = "asked to follow the open pull request again";
const ASKED_TO_FOLLOW: &str = "asked to follow the pull request from";

/// An ended pull request step's `note` as its card shows it: without why it was asked to
/// follow an open pull request, such as an earlier try's rejected push, which is history by
/// then. The step's record and its activity log keep it.
pub(crate) fn without_takeover(note: &str) -> Option<String> {
    let starts = [FOLLOWS_AGAIN, TOOK_OVER, ASKED_AGAIN, ASKED_TO_FOLLOW];
    let start = std::iter::once(0)
        .chain(note.match_indices("; ").map(|(at, _)| at + 2))
        .find(|&at| starts.iter().any(|start| note[at..].starts_with(start)));
    let Some(start) = start else {
        return Some(note.to_owned());
    };
    let before = note[..start].trim_end_matches("; ");
    // Its reason can have any words, but the notes after it are known.
    let after = [COPILOT_NOT_ASKED, WORK_ITEM_NOT_LINKED]
        .iter()
        .filter_map(|known| note[start..].find(&format!("; {known}: ")))
        .min()
        .map_or("", |at| &note[start + at + 2..]);
    let kept: Vec<&str> = [before, after]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    (!kept.is_empty()).then(|| kept.join("; "))
}

impl PullTakeover {
    /// Drops a request `to` can't take over, and says why. `queued` is the one its first peer
    /// last said waited for a slot, which that peer may not have returned.
    pub(crate) fn lost_request(
        &mut self,
        to: &crate::agent::PeerInfo,
        queued: Option<RoundRequest>,
    ) -> Option<String> {
        let returned = self
            .round
            .as_ref()
            .and_then(|round| Some((round.pending?, round.unmatched)));
        let Some((request, unmatched)) = returned else {
            let name = queued?.name();
            return Some(format!(
                "{name} couldn't be carried over: {} didn't confirm it was still waiting for a \
                 slot",
                self.from
            ));
        };
        let why = if unmatched {
            format!(
                "{} couldn't be carried over: this agent has no record of asking {} for it",
                request.name(),
                self.from
            )
        } else {
            request.refusal(to)?
        };
        // What a failed sign-in had its round leave (#4476) goes on without the request.
        self.round = self.round.take().filter(|round| !round.patch.is_empty());
        if let Some(round) = &mut self.round {
            round.pending = None;
            round.unmatched = false;
        }
        Some(why)
    }

    pub(crate) fn note(&self, peer: &str) -> String {
        if peer == self.from {
            // The assignment and activity log keep the earlier try's failure.
            FOLLOWS_AGAIN.to_owned()
        } else {
            self.describe(TOOK_OVER, Some(&self.from))
        }
    }

    pub(crate) fn assignment_note(&self, peer: &str) -> String {
        if peer == self.from {
            self.describe(ASKED_AGAIN, None)
        } else {
            self.describe(ASKED_TO_FOLLOW, Some(&self.from))
        }
    }

    fn describe(&self, action: &str, from: Option<&str>) -> String {
        let why = crate::redact::redact(&crate::runs::one_line(&self.why)).0;
        let why = crate::plan::cut_text(&why.replace(['`', '@'], ""), 300);
        match from {
            Some(from) if crate::profile::name_ok(from) => format!("{action} {from}: {why}"),
            Some(_) => format!("{action} its previous peer: {why}"),
            None => format!("{action}: {why}"),
        }
    }
}

/// A reviewer a pull request step asked for, and whether GitHub was asked to request its
/// review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub login: String,
    /// Why its review wasn't requested (none: it was).
    pub not_asked: Option<String>,
    /// It was asked as a required reviewer (an Azure DevOps user named so, see
    /// [`azure_reviewer`]).
    pub required: bool,
    /// Why a reviewer asked as a required one was asked as an optional one only (Azure DevOps
    /// added them, but didn't make them required).
    pub not_required: Option<String>,
}

impl Review {
    pub fn asked(login: &str) -> Self {
        Self {
            login: login.to_owned(),
            not_asked: None,
            required: false,
            not_required: None,
        }
    }

    /// Asked as a required reviewer.
    pub fn asked_required(login: &str) -> Self {
        Self {
            required: true,
            ..Self::asked(login)
        }
    }

    /// Asked as a required reviewer, but asked as an optional one only, for `why`.
    pub fn asked_optional_only(login: &str, why: impl Into<String>) -> Self {
        Self {
            not_required: Some(why.into()),
            ..Self::asked(login)
        }
    }

    pub fn not_asked(login: &str, why: impl Into<String>) -> Self {
        Self {
            login: login.to_owned(),
            not_asked: Some(why.into()),
            required: false,
            not_required: None,
        }
    }
}

/// What follows an Azure DevOps user a step names in `reviewers=` to make them a required
/// reviewer of its pull request on Azure Repos (`reviewers=ada@example.com!`); without it, they
/// are an optional one.
pub const REQUIRED_REVIEWER: char = '!';

/// The Azure DevOps user reviewer `name` is (by email, see [`crate::azure_repos::user_ok`]),
/// and whether it makes them required ([`REQUIRED_REVIEWER`]); none for any other name.
pub fn azure_reviewer(name: &str) -> Option<(&str, bool)> {
    let (user, required) = match name.strip_suffix(REQUIRED_REVIEWER) {
        Some(user) => (user, true),
        None => (name, false),
    };
    crate::azure_repos::user_ok(user).then_some((user, required))
}

/// Reviewer `name` without what makes an Azure DevOps user required: who they are.
pub fn reviewer_name(name: &str) -> &str {
    azure_reviewer(name).map_or(name, |(user, _)| user)
}

/// Adds reviewer `name` to `list` unless it names them already (case aside); an Azure DevOps
/// user named again as required becomes required.
pub fn add_reviewer(list: &mut Vec<String>, name: &str) {
    let who = reviewer_name(name);
    match list
        .iter_mut()
        .find(|have| reviewer_name(have).eq_ignore_ascii_case(who))
    {
        Some(have) if who != name => name.clone_into(have),
        Some(_) => {}
        None => list.push(name.to_owned()),
    }
}

/// The reviewers of `ask` that can be asked (GitHub logins and Azure DevOps users, each once,
/// at most [`crate::plan::MAX_REVIEWERS`]), and the others with why they aren't.
pub fn reviewers_to_ask(ask: &PullRequestAsk) -> (Vec<String>, Vec<Review>) {
    let (mut ok, mut not): (Vec<String>, Vec<Review>) = (Vec::new(), Vec::new());
    for login in &ask.reviewers {
        let named = ok
            .iter()
            .any(|l| reviewer_name(l).eq_ignore_ascii_case(reviewer_name(login)));
        let clean: String = login.chars().filter(|c| !c.is_control()).take(40).collect();
        if named {
            add_reviewer(&mut ok, login);
        } else if !crate::github::login_ok(login) && azure_reviewer(login).is_none() {
            not.push(Review::not_asked(
                &clean,
                "not a GitHub login or an Azure DevOps user",
            ));
        } else if ok.len() == crate::plan::MAX_REVIEWERS {
            not.push(Review::not_asked(
                &clean,
                format!("more than {} reviewers", crate::plan::MAX_REVIEWERS),
            ));
        } else {
            ok.push(login.clone());
        }
    }
    (ok, not)
}

/// What a pull request step's output says about its reviewers: who was asked to review,
/// and who wasn't and why. Logins go without `@`, so quoting it mentions no one.
pub fn reviews_text(reviews: &[Review]) -> String {
    let asked: Vec<String> = reviews
        .iter()
        .filter(|r| r.not_asked.is_none())
        .map(|r| match (&r.not_required, r.required) {
            (Some(why), _) => format!("{} (optional only, not made required: {why})", r.login),
            (None, true) => format!("{} (required)", r.login),
            (None, false) => r.login.clone(),
        })
        .collect();
    let not: Vec<String> = reviews
        .iter()
        .filter_map(|r| {
            r.not_asked
                .as_ref()
                .map(|why| format!("{} ({why})", r.login))
        })
        .collect();
    let mut text = String::new();
    if !asked.is_empty() {
        text += &format!(" Asked to review: {}.", asked.join(", "));
    }
    if !not.is_empty() {
        text += &format!(" Not asked to review: {}.", not.join("; "));
    }
    text
}

/// The labels of `ask` that can be added (names GitHub takes, each once, case aside, at most
/// [`crate::plan::MAX_LABELS`]), and the others, each with why it can't be.
pub(crate) fn labels_to_add(ask: &PullRequestAsk) -> (Vec<String>, Vec<(String, String)>) {
    let (mut ok, mut not): (Vec<String>, Vec<(String, String)>) = (Vec::new(), Vec::new());
    for label in &ask.labels {
        if ok.iter().any(|l| l.eq_ignore_ascii_case(label)) {
            continue;
        }
        let clean: String = label.chars().filter(|c| !c.is_control()).take(50).collect();
        if !crate::plan::label_ok(label) {
            not.push((clean, "not a label's name".to_owned()));
        } else if ok.len() == crate::plan::MAX_LABELS {
            let why = format!("more than {} labels", crate::plan::MAX_LABELS);
            not.push((clean, why));
        } else {
            ok.push(label.clone());
        }
    }
    (ok, not)
}

/// What a pull request step's output says about its labels: those it added to the pull
/// request, and those it didn't and why.
pub(crate) fn labels_text(added: &[String], not: &[(String, String)]) -> String {
    let mut text = String::new();
    if !added.is_empty() {
        text += &format!(" Labeled: {}.", added.join(", "));
    }
    if !not.is_empty() {
        let not: Vec<String> = not
            .iter()
            .map(|(label, why)| format!("{label} ({why})"))
            .collect();
        text += &format!(" Not labeled: {}.", not.join("; "));
    }
    text
}

/// A sign-off of the plan (an approval step it comes after), as its approver signed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignOff {
    /// The plan step it is.
    pub step: String,
    /// What the approver answered (`Approved by carol: Ship it`): the words its record signs.
    pub output: String,
    pub evidence: Evidence,
}

impl SignOff {
    /// Whether it is an approval, signed by its approver's agent for exactly its words and
    /// asked for by `requester` (the peer that asks for the pull request).
    pub fn checks_out(&self, requester: &str) -> bool {
        crate::profile::name_ok(&self.step)
            && self.evidence.kind == EvidenceKind::Approval
            && self.evidence.approved == Some(true)
            && self.evidence.requester_id == requester
            && self.evidence.verify_self(&self.output).is_ok()
    }
}

/// A pull request a step opened, or found opened from its branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub number: u64,
    pub url: String,
    /// `OPEN`, `MERGED` or `CLOSED`.
    pub state: String,
    /// It was there already: an earlier try of the step opened it.
    pub existed: bool,
    /// It carries the commit's signed proof.
    pub proof: bool,
    /// What the step's record says of the description it was opened with, such as why no
    /// template was used.
    pub description_note: Option<String>,
}

/// The CI check results for the head of a merged pull request: GitHub's checks, or on Azure
/// Repos its blocking build validations' Azure Pipelines builds (#1894).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedPullRequest {
    pub number: u64,
    pub head: String,
    pub checks: Vec<PullRequestCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestCheck {
    pub name: String,
    pub required: bool,
    /// The conclusion of a completed check, its current status, or a commit status state.
    pub result: String,
    /// How long a finished check run took, when its requester asked for CI times (see
    /// [`crate::llm::LlmTask::record_ci_times`]); absent otherwise, so other records sign as
    /// before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub millis: Option<u64>,
}

impl MergedPullRequest {
    pub(crate) fn has_passing_checks(&self) -> bool {
        // Proofkin's own maintenance status isn't CI evidence on its own.
        checks_verdict(&self.checks) == ChecksVerdict::Passed
    }
}

/// Where a pull request stands, as GitHub says (see [`pull_outcome`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PullOutcome {
    /// Still open, with its creation time in Unix seconds when supplied.
    Open(Option<u64>),
    /// It merged, as this commit.
    Merged(String),
    /// It closed without being merged, at this Unix second if GitHub supplied it.
    Closed(Option<u64>),
}

pub(crate) fn pull_time(value: &serde_json::Value) -> Result<Option<u64>> {
    value
        .as_str()
        .map(chrono::DateTime::parse_from_rfc3339)
        .transpose()
        .context("invalid pull request time")?
        .map(|at| at.timestamp().try_into())
        .transpose()
        .context("pull request time before the Unix epoch")
}

/// Whether pull request `number` of `slug` is open, merged (and as which commit), or closed
/// without being merged, as GitHub says.
pub(crate) async fn pull_outcome(api: &dyn Api, slug: &str, number: u64) -> Result<PullOutcome> {
    Ok(pull_outcome_and_base(api, slug, number).await?.0)
}

/// [`pull_outcome`], and the branch the pull request merges into when GitHub supplied it.
pub(crate) async fn pull_outcome_and_base(
    api: &dyn Api,
    slug: &str,
    number: u64,
) -> Result<(PullOutcome, Option<String>)> {
    let (owner, name) = slug
        .split_once('/')
        .with_context(|| format!("{slug} isn't owner/name"))?;
    let data = reviews::confirmed(
        api.graphql(
            "query MergedPullRequest($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { state baseRefName createdAt closedAt mergeCommit { oid } } } }",
            json!({ "owner": owner, "name": name, "number": number }),
        )
        .await?,
    )?;
    let pr = &data["repository"]["pullRequest"];
    let base = pr["baseRefName"].as_str().map(str::to_owned);
    match pr["state"].as_str() {
        Some("MERGED") => {}
        Some("CLOSED") => {
            let closed = pull_time(&pr["closedAt"]).context("invalid pull request close time")?;
            return Ok((PullOutcome::Closed(closed), base));
        }
        Some(_) => return Ok((PullOutcome::Open(pull_time(&pr["createdAt"])?), base)),
        None => bail!("GitHub didn't say whether pull request #{number} of {slug} merged"),
    }
    let oid = pr["mergeCommit"]["oid"]
        .as_str()
        .filter(|oid| matches!(oid.len(), 40 | 64) && oid.bytes().all(|c| c.is_ascii_hexdigit()))
        .context("GitHub didn't say which commit the pull request merged as")?;
    Ok((PullOutcome::Merged(oid.to_owned()), base))
}

/// The commit pull request `number` of `slug` merged as, once GitHub says it merged; none
/// while it is open, or once it closed without being merged. Development lessons are gathered
/// only from a merged pull request (#1550).
pub(crate) async fn merge_commit(api: &dyn Api, slug: &str, number: u64) -> Result<Option<String>> {
    Ok(match pull_outcome(api, slug, number).await? {
        PullOutcome::Merged(commit) => Some(commit),
        PullOutcome::Open(_) | PullOutcome::Closed(_) => None,
    })
}

/// What a head's checks say about merging it (see [`checks_verdict`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChecksVerdict {
    /// GitHub reports no check other than Proofkin's own status: CI hasn't started.
    NotStarted,
    /// A check that counts hasn't finished.
    Pending,
    /// A check that counts failed: its name, as plain text.
    Failed(String),
    /// A check that counts was cancelled, and no other run of its job on the head replaced it
    /// (#1717): it neither passed nor failed, and holds the merge until it runs again. Its
    /// name, as plain text.
    Cancelled(String),
    /// CI ran, and every check that counts passed.
    Passed,
}

/// The verdict on a head's checks. The required ones count, or all of them when none are
/// required. Green means CI ran: at least one check other than Proofkin's own `proofkin`
/// status, so a head without checks isn't green. A cancelled check neither passed nor failed
/// (#1717): a failed one comes first.
pub(crate) fn checks_verdict(checks: &[PullRequestCheck]) -> ChecksVerdict {
    let any_required = checks.iter().any(|check| check.required);
    let plain = |check: &PullRequestCheck| {
        let name = check.name.replace(char::is_control, " ");
        name.replace('`', "'").trim().to_owned()
    };
    let (mut pending, mut cancelled) = (false, None);
    for check in checks {
        if any_required && !check.required {
            continue;
        }
        match check.result.as_str() {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => {}
            "CANCELLED" => {
                cancelled.get_or_insert_with(|| plain(check));
            }
            result if check_pending(result) => pending = true,
            _ => return ChecksVerdict::Failed(plain(check)),
        }
    }
    if checks.iter().all(|check| own_status(&check.name)) {
        ChecksVerdict::NotStarted
    } else if let Some(name) = cancelled {
        ChecksVerdict::Cancelled(name)
    } else if pending {
        ChecksVerdict::Pending
    } else {
        ChecksVerdict::Passed
    }
}

/// Whether a check is Proofkin's own maintenance status, which isn't CI.
pub(crate) fn own_status(name: &str) -> bool {
    name.eq_ignore_ascii_case(STATUS_CONTEXT)
}

/// The checks of work `signed` that failed on its worker without the change too, which
/// leave the decision to the pull request's CI (see [`ci_decided`]).
pub(crate) fn deferred_checks(signed: &Evidence) -> Vec<String> {
    signed
        .checks
        .iter()
        .filter(|check| check.fails_anyway())
        .map(|check| check.name.clone())
        .collect()
}

/// The checks of work `signed` that timed out on its worker after the model finished, which
/// it left to the pull request's CI (#2790, see [`ci_decided_timed_out`]).
pub(crate) fn timed_out_checks(signed: &Evidence) -> Vec<String> {
    signed
        .checks
        .iter()
        .filter(|check| check.timed_out_for_ci())
        .map(|check| check.name.clone())
        .collect()
}

/// Whether the pull request step that ships work `signed` signs its merged head's checks
/// into its evidence ([`Evidence::pull_request`]): when its requester asked (`asked`), or
/// when the work left checks to that CI, deferred checks that fail without the change too
/// to it (#2853), or left it checks that timed out (#2790). That CI is then their gate (see
/// [`crate::runs`]).
pub(crate) fn signs_merged_checks(signed: &Evidence, asked: bool) -> bool {
    asked || !signed.left_to_ci.is_empty() || signed.checks.iter().any(|check| check.deferred())
}

/// What a pull request step says once its pull request merged, when its work's checks
/// `timed_out` timed out on the worker after the model finished: which of the merged head's
/// CI checks decided instead, and their verdict.
pub(crate) fn ci_decided_timed_out(timed_out: &[String], pull: &MergedPullRequest) -> String {
    let checks = if timed_out.len() == 1 {
        "check"
    } else {
        "checks"
    };
    format!(
        "The worker's {checks} {} timed out on the worker after the model finished, so the \
         pull request's CI decided: {}.",
        named_checks(timed_out),
        ci_verdict(pull)
    )
}

/// What a pull request step says once its pull request merged, when its work's checks
/// `deferred` failed on the worker without the change too: which of the merged head's CI
/// checks decided instead (the required ones, or all when none are), and their verdict.
pub(crate) fn ci_decided(deferred: &[String], pull: &MergedPullRequest) -> String {
    let (checks, fail) = if deferred.len() == 1 {
        ("check", "fails")
    } else {
        ("checks", "fail")
    };
    format!(
        "The worker's {checks} {} {fail} on the worker without the change too, so the pull \
         request's CI decided: {}.",
        named_checks(deferred),
        ci_verdict(pull)
    )
}

/// What a pull request step says once its pull request merged, when its work left checks
/// `left` to the pull request's CI: that CI was their gate, and its verdict.
pub(crate) fn ci_left(left: &[String], pull: &MergedPullRequest) -> String {
    let checks = if left.len() == 1 { "check" } else { "checks" };
    format!(
        "The work's {checks} {} {} {}, so that CI was the gate: {}.",
        named_checks(left),
        if left.len() == 1 { "was" } else { "were" },
        crate::evidence::LEFT_TO_CI,
        ci_verdict(pull)
    )
}

fn clean_text(text: &str) -> String {
    text.replace(char::is_control, " ").replace('`', "'")
}

/// The checks `record` holds, which `who` ran on a pull request's head merged with its base
/// in a repository without CI, for the boss to merge on (#1153): "the checks w1 ran on
/// `abc1234` merged with its base `def5678`: ✅ `lint`: exit 0 in 1.2s".
pub(crate) fn checks_without_ci(record: &Evidence, who: &str) -> String {
    let short = |commit: &str| clean_text(&commit.chars().take(7).collect::<String>());
    let git = record.git.as_ref();
    let head = git.and_then(|git| git.commit.as_deref()).map(short);
    let base = git.map(|git| short(&git.base));
    let checks: Vec<String> = record
        .checks
        .iter()
        .map(|check| check.line(false))
        .collect();
    format!(
        "the checks {} ran on `{}` merged with its base `{}`: {}",
        clean_text(who),
        head.unwrap_or_default(),
        base.unwrap_or_default(),
        checks.join(", ")
    )
}

fn named_checks(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("`{}`", clean_text(name)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Which of the merged head's CI checks decide (the required ones, or all when none are),
/// and their verdict.
fn ci_verdict(pull: &MergedPullRequest) -> String {
    let any_required = pull.checks.iter().any(|check| check.required);
    let deciding = pull
        .checks
        .iter()
        .filter(|check| !own_status(&check.name) && (check.required || !any_required))
        .map(|check| {
            format!(
                "`{}`{}: {}",
                clean_text(check.name.trim()),
                if check.required { " (required)" } else { "" },
                clean_text(check.result.trim())
            )
        })
        .collect::<Vec<_>>();
    let verdict = match checks_verdict(&pull.checks) {
        ChecksVerdict::Passed => "passed",
        ChecksVerdict::Failed(_) => "failed",
        ChecksVerdict::Cancelled(_) => "was cancelled",
        ChecksVerdict::Pending => "hadn't finished",
        ChecksVerdict::NotStarted => "didn't run",
    };
    let short: String = pull.head.chars().take(12).collect();
    if deciding.is_empty() {
        // GitHub's checks, or on Azure Repos its build validations (#1894).
        format!("no CI check was reported on its merged head `{short}`")
    } else {
        format!(
            "it {verdict} on its merged head `{short}`: {}",
            deciding.join(", ")
        )
    }
}

/// Whether a check's result (see [`PullRequestCheck::result`]) means it hasn't finished.
fn check_pending(result: &str) -> bool {
    matches!(
        result,
        "EXPECTED" | "PENDING" | "QUEUED" | "REQUESTED" | "WAITING" | "IN_PROGRESS"
    )
}

/// Whether GitHub reports a check on the head of pull request `pr` (as
/// [`GithubCredentials::pull_request_state`] reads it) other than Proofkin's own status.
pub(crate) fn ci_started(pr: &serde_json::Value) -> bool {
    let commit = &pr["commits"]["nodes"][0]["commit"];
    let head = pr["headRefOid"].as_str();
    if head.is_none() || commit["oid"].as_str() != head {
        return false;
    }
    let rollup = &commit["statusCheckRollup"];
    let checks = rollup["contexts"]["nodes"].as_array();
    checks.into_iter().flatten().any(|check| {
        let name = check["name"].as_str();
        let name = name.or(check["context"].as_str());
        name.is_some_and(|name| !own_status(name))
    })
}

/// What a step waits for while a blocking Azure DevOps branch policy still evaluates its pull
/// request (a build running, a required reviewer yet to approve).
pub(crate) const POLICIES_PENDING_WAIT: &str = "Azure DevOps' branch policies to pass";

/// What a step waits for once a blocking Azure DevOps branch policy rejected its pull request:
/// a person, who fixes what it rejected or changes their vote.
pub(crate) const POLICY_REJECTED_WAIT: &str = "a rejected Azure DevOps branch policy to pass";
/// What a pull request whose checks failed waits for, as GitHub says.
pub(crate) const CHECKS_FAILED_WAIT: &str = "failed GitHub checks to be fixed";
/// What a pull request whose checks don't pass yet waits for, as GitHub says: some can still
/// run while others failed.
pub(crate) const CHECKS_TO_PASS_WAIT: &str = "GitHub checks to pass";

/// How the wait of a pull request with a cancelled check that no other run replaced ends (see
/// [`CancelledCheck::wait`]).
pub(crate) const NO_OTHER_RUN: &str = "and no other run replaced it";

/// A check run that was cancelled on a pull request's head, and that no other run of its job
/// on the head replaced (#1717): it neither passed nor failed, gets no CI-fix round, and holds
/// the merge until it runs again. Its pull request step re-runs its GitHub Actions job (see
/// [`reruns`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelledCheck {
    /// Its name, as plain text.
    pub name: String,
    /// The head it was cancelled on.
    pub head: String,
    /// It is a check run of GitHub Actions, as its app says, and, once GitHub said which
    /// workflow runs are on the head, of a job of the repository's workflows: its step can
    /// re-run it.
    pub actions: bool,
    /// The workflow run and job IDs of its GitHub Actions job, the job its step re-runs: none
    /// until GitHub said which workflow runs are on the head.
    pub job: Option<(NonZeroU64, NonZeroU64)>,
    /// The job of a workflow file it runs, directly or through a calling job (see
    /// [`crate::github::jobs::HeadJobs::job_of`]), when GitHub said which workflow run it is
    /// of: its step re-runs each job once per head, whichever of its check runs was cancelled.
    pub(crate) workflow_job: Option<Job>,
}

impl CancelledCheck {
    /// Its head, short.
    fn short(&self) -> String {
        self.head.chars().take(7).collect()
    }

    /// What its pull request waits for: "`windows / test-windows` to run again: it was
    /// cancelled on `d38eed2` and no other run replaced it".
    pub(crate) fn wait(&self) -> String {
        format!(
            "`{}` to run again: it was cancelled on `{}` {NO_OTHER_RUN}",
            self.name,
            self.short()
        )
    }

    /// What its step's card says once the step re-ran its job: "re-ran `windows /
    /// test-windows`, cancelled on `d38eed2`: waiting for it".
    pub(crate) fn reran(&self) -> String {
        format!(
            "re-ran `{}`, cancelled on `{}`: waiting for it",
            self.name,
            self.short()
        )
    }

    /// What it is: "`windows / test-windows` was cancelled on `d38eed2` and no other run
    /// replaced it".
    fn cancelled(&self) -> String {
        format!(
            "`{}` was cancelled on `{}` {NO_OTHER_RUN}",
            self.name,
            self.short()
        )
    }

    /// What its step's card says while GitHub re-runs its job only once its workflow run has
    /// finished.
    pub(crate) fn after_run(&self) -> String {
        format!(
            "{}: re-running it once its workflow run finishes",
            self.cancelled()
        )
    }

    /// What its step's card says when a call to GitHub to re-run its job failed (`error`): it
    /// tries again.
    pub(crate) fn not_rerun(&self, error: &str) -> String {
        format!(
            "{}: couldn't re-run it, trying again: {error}",
            self.cancelled()
        )
    }

    /// What its step's card says when it waits for a person (`why`): "`windows /
    /// test-windows` was cancelled on `d38eed2` and no other run replaced it: re-run it, or
    /// press Try another round", naming the card's button by its words (#2979).
    pub(crate) fn needs_person(&self, why: &reruns::NeedsPerson) -> String {
        use reruns::NeedsPerson;
        let cancelled = self.cancelled();
        match why {
            NeedsPerson::CancelledAgain => {
                format!("{cancelled}: re-run it, or press {TRY_ANOTHER_ROUND}")
            }
            NeedsPerson::Refused(said) => format!(
                "{cancelled}: GitHub refused to re-run it ({said}); re-run it, or press \
                 {TRY_ANOTHER_ROUND}"
            ),
            NeedsPerson::NotActions => {
                format!("{cancelled}: re-run it; the step re-runs only GitHub Actions jobs")
            }
        }
    }
}

/// What GitHub reports when polled. `UNKNOWN` mergeability is not a conflict.
#[derive(Debug, Default)]
pub struct Status {
    pub state: String,
    pub conflict: Option<Conflict>,
    /// The head of a pull request whose branch is in the linked repository.
    pub head: Option<PullHead>,
    /// On Azure Repos, the head commit Azure DevOps reported with this status, also of a pull
    /// request from a fork, which has no `head`.
    pub source_commit: Option<String>,
    /// The head commit's author login, then its committer's, else the Git author name.
    pub head_author: Option<String>,
    /// The branch it merges into.
    pub base: Option<String>,
    /// The target commit reported with this head.
    pub base_commit: Option<String>,
    pub merge_state: Option<String>,
    pub is_draft: bool,
    pub draft_mergeable: bool,
    /// The rollup may contain failures, even if some checks are still running, or a cancelled
    /// check run (see `checks_cancelled`). The step's own `proofkin` status never counts
    /// (#1388): only CI's checks do.
    pub checks_pending_or_failed: bool,
    /// GitHub reports a failed or errored check in the head's rollup, other than the step's
    /// own `proofkin` status. A cancelled check run isn't one (#1717).
    pub checks_failed: bool,
    /// A check run on the head was cancelled, and no other run of its job replaced it (#1717).
    pub checks_cancelled: Option<CancelledCheck>,
    /// A check run on the head was cancelled, and another run of its job replaced it (#1717):
    /// it doesn't count, though GitHub counts it failed and says `UNSTABLE`.
    pub checks_replaced: bool,
    /// The step's own `proofkin` status on the head as GitHub reports it (`SUCCESS`,
    /// `PENDING`, `FAILURE` or `ERROR`), when the rollup lists it with every other check and
    /// its state; none otherwise, and the flags above then follow the rollup's state unless it
    /// lists a cancelled check run.
    pub own_status: Option<String>,
    /// GitHub reports a check on the head other than Proofkin's own `proofkin` status: its
    /// CI started. Without one, a head isn't ready to merge even when GitHub reports `CLEAN`
    /// (as it does for a head without checks in a repository without branch protection).
    pub ci_started: bool,
    /// On Azure Repos, a blocking branch policy that checks for linked work items (Work item
    /// linking) applies to the pull request and hasn't approved it (#1891): a step that links its
    /// run's Azure Boards work item checks the link then, and otherwise only every
    /// [`PullRequests::work_item_check`].
    pub work_item_linking_unapproved: bool,
    /// The head's checks by name and how each stands, as its rollup lists them; none when it
    /// doesn't list them all (#2496).
    pub head_checks: Option<Vec<merge_rules::HeadCheck>>,
    /// On Azure Repos, what each blocking branch policy that holds the merge still needs
    /// (#2496): the step names them rather than "Azure DevOps' branch policies to pass".
    pub policies_unmet: Vec<merge_rules::UnmetPolicy>,
    /// On Azure Repos, the approval those policies still need, if they need one (#4783).
    pub approval: Option<Box<approval_need::ApprovalNeed>>,
    /// On Azure Repos, a blocking reviewer policy applies to the pull request, and it has every
    /// approval such policies need (#4783).
    pub approved: bool,
    /// The description the pull request has (#4643); none when its host didn't say.
    pub description: Option<body::Current>,
}

impl Status {
    /// What the pull request waits for before it can merge; none once it can. A cancelled
    /// check run that no other run of its job replaced holds it until it runs again (#1717),
    /// whatever GitHub makes of the head, and the wait names it and the head; a failed check
    /// comes first, for its CI-fix round.
    pub(crate) fn merge_wait(&self) -> Option<Cow<'static, str>> {
        if let Some(cancelled) = self.cancelled_wait() {
            return Some(Cow::Owned(cancelled.wait()));
        }
        self.github_wait().map(Cow::Borrowed)
    }

    /// The cancelled check run that no other run of its job replaced, when it is what the pull
    /// request waits for (see [`Status::merge_wait`]): its step re-runs its job (#1717).
    pub(crate) fn cancelled_wait(&self) -> Option<&CancelledCheck> {
        self.checks_cancelled.as_ref().filter(|_| {
            !self.checks_failed
                && !self.can_mark_ready()
                && matches!(
                    self.merge_state.as_deref(),
                    Some("CLEAN" | "DRAFT" | "BLOCKED" | "UNSTABLE")
                )
        })
    }

    /// What the pull request waits for, as GitHub's merge state says.
    fn github_wait(&self) -> Option<&'static str> {
        match self.merge_state.as_deref() {
            Some("CLEAN" | "DRAFT") if self.can_mark_ready() => {
                Some("the draft to be marked ready for review")
            }
            Some("DRAFT") => Some("GitHub to confirm the draft's mergeability and checks"),
            Some("CLEAN") if !self.ci_started => Some(CHECKS_TO_START),
            Some("CLEAN") => None,
            Some("BEHIND") => Some("the branch to be brought up to date"),
            Some("BLOCKED") => Some(BLOCKED_WAIT),
            Some("DIRTY") => Some("merge conflicts to be resolved"),
            Some("UNSTABLE") if self.checks_failed => Some(CHECKS_FAILED_WAIT),
            // Only the step's own status keeps it from CLEAN: the step works that out itself.
            Some("UNSTABLE") if self.only_own_status_fails() && !self.ci_started => {
                Some(CHECKS_TO_START)
            }
            Some("UNSTABLE") if self.only_own_status_fails() => None,
            // CI's checks passed: GitHub counts a cancelled run that another run of its job
            // replaced as failed (#1717).
            Some("UNSTABLE") if self.checks_replaced && !self.checks_pending_or_failed => None,
            Some("UNSTABLE") => Some(CHECKS_TO_PASS_WAIT),
            Some("HAS_HOOKS") => Some("GitHub's merge hooks"),
            Some(crate::azure_repos::POLICIES_PENDING) => Some(POLICIES_PENDING_WAIT),
            Some(crate::azure_repos::POLICY_REJECTED) => Some(POLICY_REJECTED_WAIT),
            _ if self.conflict.is_some() => Some("merge conflicts to be resolved"),
            _ => Some("GitHub to confirm it can be merged"),
        }
    }

    pub(crate) fn can_mark_ready(&self) -> bool {
        self.is_draft && (self.merge_state.as_deref() == Some("CLEAN") || self.draft_mergeable)
    }

    /// Sets what `rollup`, the rollup of `head`, says of the head's checks: CI's apart from
    /// the step's own `proofkin` status (#1388), and a cancelled check run by whether another
    /// run of its job replaced it, as `jobs` says (#1717). Without every check listed, or with
    /// neither that status nor a cancelled check run among them, GitHub's state of the rollup
    /// stands for CI's.
    fn read_checks(&mut self, rollup: &serde_json::Value, jobs: Option<&HeadJobs>, head: &str) {
        let read = ci_rollup(rollup, jobs);
        (self.checks_pending_or_failed, self.checks_failed) = match &read {
            Some(read) => (
                read.pending || read.failed || read.cancelled.is_some(),
                read.failed,
            ),
            None => {
                let state = rollup_state(rollup);
                (
                    !rollup.is_null() && state.as_deref() != Some("SUCCESS"),
                    matches!(state.as_deref(), Some("FAILURE" | "ERROR")),
                )
            }
        };
        let read = read.unwrap_or_default();
        self.checks_cancelled = read.cancelled.map(|run| CancelledCheck {
            name: run.name,
            head: head.to_owned(),
            actions: run.actions,
            job: run.job,
            workflow_job: run.workflow_job,
        });
        self.checks_replaced = read.replaced;
        self.own_status = read.own;
    }

    /// How CI stands on the head (#1399): failing once a check failed, else not started
    /// until a check other than the step's own status appears, pending while one runs or one
    /// was cancelled that no other run of its job replaced (#1717), else passing.
    pub(crate) fn ci(&self) -> crate::protocol::Ci {
        use crate::protocol::Ci;
        if self.checks_failed {
            Ci::Failing
        } else if !self.ci_started {
            Ci::NotStarted
        } else if self.checks_pending_or_failed {
            Ci::Pending
        } else {
            Ci::Passing
        }
    }

    /// Whether the step's own `proofkin` status is the only check on the head that isn't
    /// passing: CI's checks passed.
    fn only_own_status_fails(&self) -> bool {
        !self.checks_pending_or_failed && !self.own_status_passed()
    }

    /// Whether GitHub reports the step's own status on the head as passing, or doesn't list
    /// it apart from the other checks.
    pub(crate) fn own_status_passed(&self) -> bool {
        self.own_status
            .as_deref()
            .is_none_or(|state| state == "SUCCESS")
    }
}

/// A head's checks as its rollup (`statusCheckRollup`) lists them, each check run read by the
/// rule for check runs (see [`ci::check_run_conclusion`], #1623), and a cancelled one by
/// whether another run of its job replaced it (#1717).
#[derive(Debug, Default)]
struct RollupChecks {
    /// A check other than the step's own `proofkin` status hasn't finished.
    pending: bool,
    /// One of them failed.
    failed: bool,
    /// A check run was cancelled, and no other run of its job on the head replaced it. It
    /// neither passed nor failed.
    cancelled: Option<CancelledRun>,
    /// A check run was cancelled, and another run of its job on the head replaced it: it
    /// doesn't count, though GitHub counts it failed.
    replaced: bool,
    /// A check run counts as finished by its conclusion, though its status says it isn't.
    concluded: bool,
    /// The step's own status's state, when the rollup lists it.
    own: Option<String>,
}

/// A check run of a head's rollup that was cancelled, and that no other run of its job on the
/// head replaced (see [`CancelledCheck`]).
#[derive(Debug)]
struct CancelledRun {
    /// Its name, as plain text.
    name: String,
    /// It is a check run of GitHub Actions whose job its step can re-run, as far as it can tell
    /// (see [`CancelledCheck::actions`]).
    actions: bool,
    /// Its GitHub Actions job's workflow run and job IDs, when the jobs of the head's check
    /// runs were read.
    job: Option<(NonZeroU64, NonZeroU64)>,
    /// The job of a workflow file it runs, when the jobs of the head's check runs were read.
    workflow_job: Option<Job>,
}

impl CancelledRun {
    /// Cancelled check run `check`, a node of the rollup, with its job as `jobs` tells it.
    fn of(check: &serde_json::Value, jobs: Option<&HeadJobs>) -> Self {
        let name = check["name"].as_str().unwrap_or("a check");
        let name = crate::redact::redact(name).0;
        let name = name.replace(char::is_control, " ").replace('`', "'");
        let job = jobs.and_then(|jobs| jobs.job_ids(check));
        Self {
            name: name.trim().to_owned(),
            // Once its jobs were read, a check run of GitHub Actions that isn't a job of the
            // repository's workflows, as one an action made, is none its step can re-run.
            actions: check["checkSuite"]["app"]["slug"] == "github-actions"
                && (jobs.is_none() || job.is_some()),
            job,
            workflow_job: jobs.and_then(|jobs| jobs.job_of(check)),
        }
    }
}

/// The head's checks by name as its rollup lists them (see [`Status::head_checks`]): a check
/// with several runs counts by its best (passed, then running, then failed); none when the
/// rollup doesn't list them all. No rollup: no check.
pub(crate) fn head_checks(rollup: &serde_json::Value) -> Option<Vec<merge_rules::HeadCheck>> {
    use merge_rules::{CheckState, HeadCheck};
    if rollup.is_null() {
        return Some(Vec::new());
    }
    let contexts = &rollup["contexts"];
    if contexts["pageInfo"]["hasNextPage"].as_bool() == Some(true) {
        return None;
    }
    let mut checks: Vec<HeadCheck> = Vec::new();
    for check in contexts["nodes"].as_array()? {
        let (name, state) = if let Some(context) = check["context"].as_str() {
            let state = match check["state"].as_str()? {
                "SUCCESS" => CheckState::Passed,
                "PENDING" | "EXPECTED" => CheckState::Pending,
                _ => CheckState::Failed,
            };
            (context, state)
        } else {
            let state = match ci::check_run_conclusion(check).as_deref() {
                Some("SUCCESS" | "NEUTRAL" | "SKIPPED") => CheckState::Passed,
                Some("CANCELLED") | None => CheckState::Pending,
                Some(_) => CheckState::Failed,
            };
            (check["name"].as_str()?, state)
        };
        let rank = |state: CheckState| match state {
            CheckState::Passed => 0,
            CheckState::Pending => 1,
            CheckState::Failed => 2,
        };
        match checks.iter_mut().find(|seen| seen.name == name) {
            Some(seen) if rank(state) < rank(seen.state) => seen.state = state,
            Some(_) => {}
            None => checks.push(HeadCheck {
                name: name.to_owned(),
                state,
            }),
        }
    }
    Some(checks)
}

/// The head's rollup read check by check (see [`RollupChecks`]), a cancelled check run by the
/// jobs `jobs` says the check runs run (none: no run replaced another); none when the rollup
/// doesn't list every check with its state.
fn rollup_checks(rollup: &serde_json::Value, jobs: Option<&HeadJobs>) -> Option<RollupChecks> {
    let contexts = &rollup["contexts"];
    if contexts["pageInfo"]["hasNextPage"].as_bool() == Some(true) {
        return None;
    }
    let nodes = contexts["nodes"].as_array()?;
    let replaced = match jobs {
        Some(jobs) => crate::github::jobs::replaced(nodes, |check| jobs.job_of(check)),
        None => vec![false; nodes.len()],
    };
    let mut checks = RollupChecks::default();
    for (check, replaced) in nodes.iter().zip(replaced) {
        if let Some(context) = check["context"].as_str() {
            let state = check["state"].as_str()?;
            if own_status(context) {
                checks.own = Some(state.to_owned());
                continue;
            }
            match state {
                "SUCCESS" => {}
                "PENDING" | "EXPECTED" => checks.pending = true,
                _ => checks.failed = true,
            }
            continue;
        }
        let status = check["status"].as_str()?;
        match ci::check_run_conclusion(check).as_deref() {
            Some(conclusion) => {
                checks.concluded |= status != "COMPLETED";
                match conclusion {
                    "SUCCESS" | "NEUTRAL" | "SKIPPED" => {}
                    "CANCELLED" if replaced => checks.replaced = true,
                    // The first whose job its step can re-run comes first (#1717).
                    "CANCELLED" => {
                        let run = CancelledRun::of(check, jobs);
                        if checks
                            .cancelled
                            .as_ref()
                            .is_none_or(|first| first.job.is_none() && run.job.is_some())
                        {
                            checks.cancelled = Some(run);
                        }
                    }
                    _ => checks.failed = true,
                }
            }
            // A completed check run without a conclusion isn't read.
            None if status == "COMPLETED" => return None,
            None => checks.pending = true,
        }
    }
    Some(checks)
}

/// What the head's rollup (`statusCheckRollup`) says of the checks other than the step's own
/// `proofkin` status (#1388), and that status's state, a cancelled check run read by `jobs`
/// (see [`rollup_checks`]). None when the rollup doesn't list every check with its state, or
/// lists neither that status nor a cancelled check run: GitHub's own state then stands for
/// CI's (see [`rollup_state`]).
fn ci_rollup(rollup: &serde_json::Value, jobs: Option<&HeadJobs>) -> Option<RollupChecks> {
    rollup_checks(rollup, jobs)
        .filter(|checks| checks.own.is_some() || checks.cancelled.is_some() || checks.replaced)
}

/// Whether CI's checks in a head's rollup passed, though GitHub counts a cancelled check run
/// among them failed and says the pull request is `UNSTABLE`: another run of its job on the
/// head replaced it (#1717), as `jobs` says. The step's own `proofkin` status, when the rollup
/// lists it, passed too.
pub(crate) fn passed_with_replaced(rollup: &serde_json::Value, jobs: &HeadJobs) -> bool {
    rollup_checks(rollup, Some(jobs)).is_some_and(|checks| {
        checks.replaced
            && !checks.pending
            && !checks.failed
            && checks.cancelled.is_none()
            && checks.own.as_deref().is_none_or(|own| own == "SUCCESS")
    })
}

/// The state of a head's rollup (`statusCheckRollup`) by the rule for check runs (#1623).
/// GitHub's own `state` reads a check run by its status alone: while it says a check hasn't
/// finished, and the rollup lists every check, a check run that counts as finished by its
/// conclusion has the state worked out again from them, as GitHub works it out: `FAILURE`
/// once one failed or was cancelled, even while another runs, else `PENDING` while one hasn't
/// finished, else `SUCCESS`. None without a state.
pub(crate) fn rollup_state(rollup: &serde_json::Value) -> Option<String> {
    let state = rollup["state"].as_str()?;
    let Some(checks) = rollup_checks(rollup, None)
        .filter(|checks| checks.concluded && matches!(state, "PENDING" | "EXPECTED"))
    else {
        return Some(state.to_owned());
    };
    let own = checks.own.as_deref();
    let state = if checks.failed
        || checks.cancelled.is_some()
        || matches!(own, Some("FAILURE" | "ERROR"))
    {
        "FAILURE"
    } else if checks.pending || matches!(own, Some("PENDING" | "EXPECTED")) {
        state
    } else {
        "SUCCESS"
    };
    Some(state.to_owned())
}

/// The state of CI's checks in a head's rollup (`statusCheckRollup`), as [`rollup_state`]
/// works it out but without Proofkin's own `proofkin` status (#3032), when the rollup lists it
/// with every other check: on a lessons pull request that status is the boss's own verdict on
/// a repair round, not a check to fix. A check with several runs counts by its best, as
/// [`head_checks`] counts it, so a failed run another of its runs passed since doesn't count;
/// a cancelled check run counts as failed, as GitHub counts it, unless another run of its
/// check passed or still runs. A rollup that doesn't list every check gives GitHub's state.
pub(crate) fn ci_state(rollup: &serde_json::Value) -> Option<String> {
    let state = rollup_state(rollup)?;
    if rollup_checks(rollup, None).is_none_or(|checks| checks.own.is_none()) {
        return Some(state);
    }
    let ci = match ci_ranks(rollup)?.iter().map(|(_, rank)| *rank).max() {
        Some(2) => "FAILURE",
        Some(1) => "PENDING",
        _ => "SUCCESS",
    };
    Some(ci.to_owned())
}

/// Whether a check other than Proofkin's own `proofkin` status still runs on a head, as its
/// rollup (`statusCheckRollup`) lists them, even while another failed: a check counts by its
/// best run, as [`ci_state`] counts it, so a failed run another run of it re-runs still runs.
/// A rollup that doesn't list every check gives GitHub's state.
pub(crate) fn ci_running(rollup: &serde_json::Value) -> bool {
    match rollup_checks(rollup, None).and_then(|_| ci_ranks(rollup)) {
        Some(checks) => checks.iter().any(|(_, rank)| *rank == 1),
        None => matches!(
            rollup_state(rollup).as_deref(),
            Some("PENDING" | "EXPECTED")
        ),
    }
}

/// Each check in a head's rollup but Proofkin's own status, by name, with its best run's rank:
/// passed (0), then running (1), then failed (2). None when a check's state isn't read.
fn ci_ranks(rollup: &serde_json::Value) -> Option<Vec<(&str, u8)>> {
    let mut checks: Vec<(&str, u8)> = Vec::new();
    for check in rollup["contexts"]["nodes"].as_array()? {
        let (name, rank) = match check["context"].as_str() {
            Some(context) if own_status(context) => continue,
            Some(context) => (
                context,
                match check["state"].as_str()? {
                    "SUCCESS" => 0,
                    "PENDING" | "EXPECTED" => 1,
                    _ => 2,
                },
            ),
            None => (
                check["name"].as_str()?,
                match ci::check_run_conclusion(check).as_deref() {
                    Some("SUCCESS" | "NEUTRAL" | "SKIPPED") => 0,
                    None => 1,
                    Some(_) => 2,
                },
            ),
        };
        match checks.iter_mut().find(|(seen, _)| *seen == name) {
            Some((_, seen)) => *seen = (*seen).min(rank),
            None => checks.push((name, rank)),
        }
    }
    Some(checks)
}

#[derive(Debug, PartialEq, Eq)]
pub struct PullHead {
    pub id: String,
    pub branch: String,
    pub commit: String,
}

/// The two tips of an open, conflicting pull request from this repository.
#[derive(Debug, PartialEq, Eq)]
pub struct Conflict {
    pub id: String,
    pub base: String,
    pub base_commit: String,
    pub branch: String,
    pub head_commit: String,
}

/// Who asks for a pull request, as its description names them (see [`description`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Asked {
    /// The peer that asks (by its name on this agent's allowlist).
    pub by: String,
    /// The name its owner gave themselves, as its hello said it (#1890), if it said one. The
    /// peer chose it, so the description shows it only as code beside `by`: it mentions no
    /// one, links nothing, and `by` still says who asked.
    pub display_name: Option<String>,
    /// The evidence run it is part of.
    pub run: Option<String>,
    /// That run's plan ID (see [`crate::runs::RunRecord::plan`]).
    pub plan: Option<u64>,
    /// Its plan step; none when it was asked for from a finished run's card.
    pub step: Option<String>,
    /// This agent's owner approved opening it (the folder has them approve each one).
    pub approval: Option<OwnerApproval>,
    /// The GitHub account the asking peer proved it signs in with (#1204), if it did.
    pub github: Option<crate::trust::ProvenGithub>,
    /// Who did the work (#1208); none: the description doesn't say.
    pub done_by: Option<DoneBy>,
    /// The Azure Boards work item of its run tracked there (#1891), which a GitHub pull
    /// request's description names as `AB#N` for the Azure Boards app to link it. On Azure
    /// Repos the step links the pull request to it instead.
    pub work_item: Option<u64>,
    /// The pull requests its plan takes over (see [`PullRequestAsk::supersedes`]), which a
    /// GitHub pull request's description names.
    pub supersedes: Vec<String>,
    /// Checks of the merge before opening that timed out and were left to CI.
    pub opening_timeouts: Vec<crate::evidence::CheckResult>,
}

/// The agent and the model that did a pull request's work, as its description names them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DoneBy {
    /// The agent that did it, by the name its signed record has.
    pub agent: String,
    /// The release it worked as, if any (see [`Evidence::agent`]).
    pub release: Option<String>,
    /// The AI agent it ran.
    pub provider: Option<crate::llm::Provider>,
    /// The model, as the work's commit names it.
    pub model: Option<String>,
}

impl DoneBy {
    /// Who did the work `signed` records: on the route it fell back to if it did, with the
    /// model its commit names (`model`), else that route's.
    pub fn of(signed: &Evidence, model: Option<String>) -> Self {
        let route = signed.fallback.as_ref().map(|fallback| &fallback.to);
        Self {
            agent: signed.signer.clone(),
            release: signed.agent.clone(),
            provider: route.map(|route| route.provider).or(signed.provider),
            model: model.or_else(|| route.and_then(|route| route.model.clone())),
        }
    }
}

/// A folder owner's answer approving a pull request, before it is opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerApproval {
    /// Who approved it: this agent's name.
    pub by: String,
    /// What they noted (may be empty).
    pub note: String,
}

/// Opens and follows the pull requests of peers' pull request steps. The host sets it
/// (see [`crate::agent::AgentConfig::pulls`]); tests use a fake.
#[async_trait]
pub trait PullRequests: Send + Sync {
    /// Opens a pull request from `ask.branch` of folder `share`'s repository into its
    /// branch, closing `issues` and the issues its commit is for, with the commit's proof,
    /// who asked for it and how (`asked`) and `ask`'s sign-offs (checked already). If one
    /// was opened from the branch as it is, that one.
    async fn open(
        &self,
        share: &str,
        ask: &PullRequestAsk,
        issues: &[String],
        asked: &Asked,
    ) -> Result<Opened>;

    /// Whether [`Self::open_at`] opens folder `share`'s pull request from a head the step
    /// made: a merge of the base's latest commit into the branch's commit (#2804).
    fn opens_on_merge(&self, _share: &str) -> bool {
        false
    }

    /// [`Self::open`], with the branch pushed at `head` when there is one (see
    /// [`Self::opens_on_merge`]): a merge on `ask.commit`, whose proof the pull request
    /// carries. One opened from the branch at `head` counts as opened before too. It answers
    /// whether the pull request's head is `head`.
    async fn open_at(
        &self,
        share: &str,
        ask: &PullRequestAsk,
        issues: &[String],
        asked: &Asked,
        _head: Option<&str>,
    ) -> Result<(Opened, bool)> {
        Ok((self.open(share, ask, issues, asked).await?, false))
    }

    /// The pull request an earlier try opened from `ask`'s branch as it is, if there is one.
    async fn find(&self, share: &str, ask: &PullRequestAsk) -> Result<Option<Opened>>;

    /// State and mergeability of pull request `number` of folder `share`'s repository.
    async fn status(&self, share: &str, number: u64) -> Result<Status>;

    /// Fills in `head` in Proofkin's part of the description of pull request `number`, as it is
    /// on the pull request now (#4643, see [`body::Current::update`]).
    async fn update_description(
        &self,
        _share: &str,
        _number: u64,
        _head: &body::HeadChecks,
    ) -> Result<body::Update> {
        Ok(body::Update::Same)
    }

    /// Confirms the merged pull request's head and reads its checks, passing or not: on Azure
    /// Repos, its Azure Pipelines builds.
    async fn merged_evidence(
        &self,
        _share: &str,
        _number: u64,
        _branch: &str,
    ) -> Result<Option<MergedPullRequest>> {
        Ok(None)
    }

    /// The review threads and, when needed, the step's earlier comments on a pull request.
    async fn review_threads(
        &self,
        _share: &str,
        _id: &str,
        _history: bool,
    ) -> Result<Option<ReviewThreads>> {
        Ok(None)
    }

    /// A failed required check on the pull request's specified head, if there is one. A failed
    /// check run from a workflow the step's `labels` start counts as a required one (#1646).
    async fn failed_check(
        &self,
        _share: &str,
        _number: u64,
        _head: &str,
        _labels: &[String],
    ) -> Result<Option<FailedCheck>> {
        Ok(None)
    }

    /// Every failed check that counts on the pull request's specified head, as
    /// [`Self::failed_check`] counts them, each as the latest attempt of its check run failed
    /// (#2086): the one it gives first. None when GitHub reports another head. A pull request
    /// step queues a CI-fix round with them, and the round reads them again once it has its
    /// slot.
    async fn failed_checks(
        &self,
        share: &str,
        number: u64,
        head: &str,
        labels: &[String],
    ) -> Result<Option<Vec<FailedCheck>>> {
        let failed = self.failed_check(share, number, head, labels).await?;
        Ok(Some(failed.into_iter().collect()))
    }

    /// The log a CI-fix round reads of failed check `check` of folder `share`'s repository:
    /// its GitHub Actions job's failed steps (see [`FailedCheck::log`]), saying as `wait` does
    /// what it waits for while the job's run goes on; on Azure Repos, the failed tasks of its
    /// Azure Pipelines build. None if a later attempt passed while waiting for the log.
    async fn ci_log(
        &self,
        share: &str,
        check: &FailedCheck,
        wait: &LogWait<'_>,
    ) -> Result<Option<CiLog>> {
        let (repo, creds) = self.merge_repository(share).await?;
        check.log(&repo, &creds, Some(wait)).await
    }

    /// The failed checks of `earlier`, the head the pull request had just before `head`, as
    /// [`Self::failed_checks`] counts them, that `head` has no result of its own of: a review
    /// round fixes the tests they name (#4940).
    async fn earlier_failed_checks(
        &self,
        _share: &str,
        _number: u64,
        _earlier: &str,
        _head: &str,
        _labels: &[String],
    ) -> Result<Vec<FailedCheck>> {
        Ok(Vec::new())
    }

    /// The log of failed check `check` as [`Self::ci_log`] reads it, without waiting for its
    /// run: none if CI gives none now.
    async fn ci_log_now(&self, _share: &str, _check: &FailedCheck) -> Result<Option<CiLog>> {
        Ok(None)
    }

    /// Cancels the queued and running `pull_request` workflow runs on the pull request's
    /// `head`, answering how many it cancelled.
    async fn cancel_ci(&self, _share: &str, _number: u64, _head: &str) -> Result<usize> {
        Ok(0)
    }

    /// Re-runs job `job` of GitHub Actions workflow run `run` of folder `share`'s repository:
    /// the job of a check run cancelled on a pull request's head that no other run of its job
    /// replaced (#1717; see [`GithubCredentials::rerun_job`]). A failure that passes fails:
    /// GitHub may have taken the re-run.
    async fn rerun_job(
        &self,
        _share: &str,
        _run: NonZeroU64,
        _job: NonZeroU64,
    ) -> Result<JobRerun> {
        Ok(JobRerun::Refused(
            "this agent doesn't re-run GitHub Actions jobs".to_owned(),
        ))
    }

    /// Whether GitHub Actions workflow run `run` of folder `share`'s repository has finished:
    /// GitHub re-runs a job of it only then (#1717).
    async fn workflow_run_finished(&self, _share: &str, _run: NonZeroU64) -> Result<bool> {
        Ok(true)
    }

    /// Whether folder `share`'s repository has GitHub Actions workflows on its default
    /// branch (`.github/workflows/*.yml`): a repository without any has no CI to wait for
    /// (#1153).
    async fn has_workflows(&self, _share: &str) -> Result<bool> {
        Ok(true)
    }

    /// Whether CI didn't start on `head` of pull request `number` of folder `share`'s
    /// repository, a head without CI checks the step first saw `waited` ago (see
    /// [`GithubCredentials::ci_not_started`], which the boss's watch asks too, after `wait`,
    /// #1367; on Azure Repos, its build validations that didn't run).
    async fn ci_not_started(
        &self,
        _share: &str,
        _number: u64,
        _head: &str,
        _waited: Duration,
        _wait: Duration,
    ) -> Result<Option<crate::github::CiNotStarted>> {
        Ok(None)
    }

    /// Starts CI that didn't start on pull request `number` (`found`) again without a commit,
    /// where its host can: on Azure Repos, queues each build validation that didn't run again.
    /// What it did, in words; none where the host can't, and the step pushes an empty commit
    /// instead (#1367).
    async fn queue_ci(
        &self,
        _share: &str,
        _number: u64,
        _found: &crate::github::CiNotStarted,
    ) -> Result<Option<String>> {
        Ok(None)
    }

    /// GitHub Actions as GitHub's status page reports it for folder `share`'s repository;
    /// none for a host whose status page Proofkin doesn't read (#1367).
    async fn actions_status(&self, _share: &str) -> Result<Option<crate::github::ActionsStatus>> {
        Ok(None)
    }

    /// Restores the Copilot request across attempts. After a step's own push, `head`
    /// also gives permission to ask on that commit, if this profile has opted in or
    /// `boss_asks`: the step's boss, its owner's own peer, has (#1282).
    async fn copilot_review(
        &self,
        _share: &str,
        _number: u64,
        _head: Option<&str>,
        _boss_asks: bool,
    ) -> Result<(CopilotReview, Option<String>)> {
        Ok((CopilotReview::default(), None))
    }

    async fn copilot_reviewed(
        &self,
        _share: &str,
        _id: &str,
        _review: &CopilotReview,
    ) -> Result<bool> {
        bail!("this agent doesn't read Copilot reviews")
    }

    async fn mark_ready(&self, _share: &str, _id: &str) -> Result<()> {
        bail!("this agent doesn't mark drafts ready for review")
    }

    async fn reply_to_review(&self, _share: &str, _thread: &str, _body: &str) -> Result<()> {
        bail!("this agent doesn't reply to pull request reviews")
    }

    async fn resolve_review(&self, _share: &str, _thread: &str) -> Result<()> {
        bail!("this agent doesn't resolve pull request reviews")
    }

    async fn reopen_review(&self, _share: &str, _thread: &str) -> Result<()> {
        bail!("this agent doesn't reopen pull request reviews")
    }

    /// The linked clone and the account that fetched and pushed the pull request's work. Each
    /// call reads the account's token again, so a caller whose token was refused gets a fresh
    /// one here (#4604).
    async fn merge_repository(&self, _share: &str) -> Result<(Repo, GithubCredentials)> {
        bail!("this agent doesn't update pull requests")
    }

    /// Posts a maintenance comment on the pull request with this GitHub node ID.
    async fn comment(&self, _share: &str, _id: &str, _body: &str) -> Result<()> {
        bail!("this agent doesn't comment on pull requests")
    }

    /// Reports maintenance on a commit of the folder's linked repository.
    async fn set_commit_status(
        &self,
        _share: &str,
        _commit: &str,
        _state: CommitStatus,
        _description: &str,
    ) -> Result<()> {
        bail!("this agent doesn't set commit statuses")
    }

    /// Asks reviewers `logins` (GitHub accounts, or on Azure Repos also Azure DevOps users, see
    /// [`azure_reviewer`]) to review pull request `number` of folder `share`'s repository (one
    /// it just opened), one at a time, since GitHub refuses the whole request for one it can't
    /// ask. Its own account, the pull request's author, isn't asked.
    async fn request_reviews(&self, share: &str, number: u64, logins: &[String]) -> Vec<Review>;

    /// Adds `labels` to pull request `number` of folder `share`'s repository (one it just
    /// opened), so that a workflow that runs on a label runs on it.
    async fn add_labels(&self, _share: &str, _number: u64, _labels: &[String]) -> Result<()> {
        bail!("this agent doesn't label pull requests")
    }

    /// Links pull request `number` of folder `share`'s repository to Azure Boards work item
    /// `item` (#1891), unless it is linked already: whether it linked it now. Only Azure Repos
    /// links one so: on GitHub, the pull request's description names it when it is opened
    /// (see [`Asked::work_item`]).
    async fn link_work_item(
        &self,
        _share: &str,
        _number: u64,
        _item: &crate::plan::NamedWorkItem,
    ) -> Result<bool> {
        Ok(false)
    }

    /// The approval policy of base branch `base` for pull request `number` of folder
    /// `share`'s repository (see [`approvals::Policy`]); none when this agent doesn't
    /// follow approvals, and the step then leaves them to GitHub's merge state.
    async fn approval_policy(
        &self,
        _share: &str,
        _number: u64,
        _base: &str,
    ) -> Result<Option<approvals::Policy>> {
        Ok(None)
    }

    /// Pull request `number`'s review decision, latest reviews and review requests.
    async fn approval_reviews(&self, _share: &str, _number: u64) -> Result<approvals::PullReviews> {
        bail!("this agent doesn't read pull request reviews")
    }

    /// What a message that asks for an approval of pull request `number` says of it beside what
    /// the step knows (#4783); with a base branch in `owners_on`, also the code owners that
    /// branch gives its changed files.
    async fn approval_facts(
        &self,
        _share: &str,
        _number: u64,
        _owners_on: Option<&str>,
    ) -> Result<approval_need::ApprovalFacts> {
        Ok(approval_need::ApprovalFacts::default())
    }

    /// Every check of pull request `number`'s head `head` by name, for one whose
    /// [`Status::head_checks`] doesn't list them all (#4783).
    async fn every_check(
        &self,
        _share: &str,
        _number: u64,
        _head: &str,
    ) -> Result<Vec<merge_rules::HeadCheck>> {
        bail!("this agent doesn't list all checks of a pull request's head")
    }

    /// Which of `environments`, that the base branch requires a deployment to, commit `head` of
    /// folder `share`'s repository wasn't deployed to successfully, in words (#4783); none when
    /// it was to each.
    async fn deployment_missing(
        &self,
        _share: &str,
        _head: &str,
        _environments: &[String],
    ) -> Result<Option<String>> {
        Ok(None)
    }

    /// The effective merge rules of base branch `base` of folder `share`'s repository, kept a
    /// few minutes (#2496, see [`merge_rules::MergeRules`]); none when this agent doesn't read
    /// them, and the step then leaves them to GitHub's merge state.
    async fn merge_rules(
        &self,
        _share: &str,
        _base: &str,
    ) -> Result<Option<merge_rules::MergeRules>> {
        Ok(None)
    }

    /// Lets the merge rules kept for base branch `base` of folder `share`'s repository go
    /// stale, as an event said they changed (#2522): the next [`PullRequests::merge_rules`]
    /// reads them again, and a reading GitHub answers only in part still doesn't replace them.
    fn forget_merge_rules(&self, _share: &str, _base: &str) {}

    /// Asks GitHub to request `reviewer`'s review of pull request `number`.
    async fn request_review(
        &self,
        _share: &str,
        _number: u64,
        _reviewer: &approvals::Reviewer,
    ) -> Result<()> {
        bail!("this agent doesn't request reviews")
    }

    /// Brings folder `share`'s clone up to its repository's latest commit before a task
    /// starts in it, if the folder is a linked repository's clone (see
    /// [`GithubCredentials::update_clone`] for `max_age`); other folders are left as they are.
    async fn update(&self, _share: &str, _max_age: Duration) -> Result<CloneUpdate> {
        Ok(CloneUpdate::NotLinked)
    }

    /// Fetches the linked repository for a task already in a worktree at `base`.
    /// Other folders are left as they are.
    async fn task_base(&self, _share: &str, _base: &str) -> Result<TaskBase> {
        Ok(TaskBase::Unchanged)
    }

    /// How long to wait before asking again about an open pull request.
    fn poll(&self) -> Duration {
        POLL
    }

    /// The hub and the repository (`host/owner/name`) whose GitHub events wake a pull request
    /// step in folder `share` (#2522); none: the step only looks.
    fn events(&self, _share: &str) -> Option<(crate::github_events::Hub, String)> {
        None
    }

    /// How long a step waits before it looks at its pull request (`part`, its URL) again:
    /// [`PullRequests::poll`] while its repository's subscription is down, and 5 to 10 minutes
    /// while it is up (see [`crate::github_events::look_interval`]).
    fn poll_every(&self, listening: bool, part: &str) -> Duration {
        if listening {
            crate::github_events::look_interval(true, part)
        } else {
            self.poll()
        }
    }

    /// What to tell the feed when GitHub's rate limit for the token it asks with runs low or
    /// out, once until it resets: [`PullRequests::poll`] waits longer meanwhile.
    fn rate_notice(&self) -> Option<String> {
        None
    }

    /// How long a step waits for GitHub to start a check on a head it first saw before it
    /// says a person is needed.
    #[doc(hidden)]
    fn checks_start_wait(&self) -> Duration {
        CHECKS_START_WAIT
    }

    /// How long a step waits for a GitHub Actions check suite on a head without CI checks
    /// before it says CI didn't start there (#1367).
    #[doc(hidden)]
    fn ci_start_wait(&self) -> Duration {
        crate::github::CI_START_WAIT
    }

    /// How long a pull request step that links its run's Azure Boards work item (#1891) goes
    /// between checks of the link while no branch policy waits for it (see
    /// [`Status::work_item_linking_unapproved`]).
    #[doc(hidden)]
    fn work_item_check(&self) -> Duration {
        WORK_ITEM_CHECK
    }

    #[doc(hidden)]
    fn maintenance_retry_delays(&self) -> [Duration; 2] {
        maintenance::RETRY_DELAYS
    }

    #[doc(hidden)]
    fn maintenance_check_timeout(&self) -> Duration {
        crate::evidence::CHECK_TIMEOUT
    }

    /// How long the model of a round's try may run ([`maintenance::ROUND_MODEL_LIMIT`], #4664).
    #[doc(hidden)]
    fn maintenance_model_limit(&self) -> Duration {
        maintenance::ROUND_MODEL_LIMIT
    }
}

/// Whether `branch` can be a task branch: `p2p/`, then letters, digits, `-`, `_`, `.` and
/// `/`, without `..` or a part starting with `.` or `-`.
pub fn task_branch_ok(branch: &str) -> bool {
    let Some(rest) = branch.strip_prefix("p2p/") else {
        return false;
    };
    branch.len() <= 200
        && !rest.is_empty()
        && rest.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with(['.', '-'])
                && !part.ends_with(".lock")
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
        && !branch.contains("..")
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Updated {
    pub branch: String,
    pub signed: String,
    /// 0 for a merge about to be pushed, whose pull request isn't open yet.
    pub number: u64,
    /// The checks that timed out as the pull request opened, left to its CI (#3833): each
    /// later head's record keeps them, for a resume of the step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opening_timeouts: Vec<crate::evidence::CheckResult>,
}

impl Updated {
    /// The record commit `rev` of `repo` has, if it is of `branch`'s work `signed`.
    async fn read(repo: &Path, branch: &str, signed: &str, rev: &str) -> Result<Option<Self>> {
        let record =
            crate::worktree::read_note_under(repo, crate::worktree::PR_UPDATES_REF, rev).await?;
        Ok(record
            .map(|note| serde_json::from_str::<Self>(&note))
            .transpose()
            .context("reading the pull request update's record")?
            .filter(|update| update.branch == branch && update.signed == signed))
    }

    /// The checks that timed out as the pull request of `branch`'s work `signed` opened, as
    /// the record of its head `commit` keeps them, or else that of the local branch's head.
    pub(crate) async fn opening_timeouts(
        repo: &Path,
        branch: &str,
        signed: &str,
        commit: &str,
    ) -> Result<Vec<crate::evidence::CheckResult>> {
        for rev in [commit, &format!("refs/heads/{branch}")] {
            if let Some(update) = Self::read(repo, branch, signed, rev).await? {
                return Ok(update.opening_timeouts);
            }
        }
        Ok(Vec::new())
    }
}

/// The provider a pull request step's rounds run on at an agent that `serves` some: that of the
/// `work` it follows, if served there, else the first.
pub(crate) fn rounds_run_on(work: Option<Provider>, serves: &[Provider]) -> Option<Provider> {
    work.filter(|provider| serves.contains(provider))
        .or_else(|| serves.first().copied())
}

/// The verified original work and, on a resume only, the PR whose head this agent updated.
pub(crate) struct CheckedWork {
    pub signed: Evidence,
    pub resume: Option<Resumed>,
}

/// The pull request a resumed step goes on with.
pub(crate) struct Resumed {
    pub head: String,
    pub number: u64,
    /// See [`Updated::opening_timeouts`].
    pub opening_timeouts: Vec<crate::evidence::CheckResult>,
}

/// Only work signed for the requester may open a PR, and only at its original commit.
/// A maintenance merge may only resume the existing PR, never open a new one.
pub(crate) async fn check_own_work(
    repo: &Path,
    ask: &PullRequestAsk,
    requester: &str,
    me: &str,
) -> Result<CheckedWork> {
    if !task_branch_ok(&ask.branch) {
        bail!("{:?} isn't a branch a task made (p2p/...)", ask.branch);
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/heads/{}^{{commit}}", ask.branch))
        .stdin(Stdio::null())
        .output()
        .await
        .context("running git")?;
    if !out.status.success() {
        bail!("there is no branch {} in this folder any more", ask.branch);
    }
    let head = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let resume = if head == ask.commit {
        None
    } else {
        let Some(update) = Updated::read(repo, &ask.branch, &ask.commit, &head).await? else {
            bail!(
                "branch {} moved on from the step's commit {}: its pull request would carry other work",
                ask.branch,
                ask.commit.chars().take(12).collect::<String>()
            );
        };
        Some(Resumed {
            head,
            number: update.number,
            opening_timeouts: update.opening_timeouts,
        })
    };
    let note = crate::worktree::read_note(repo, &ask.commit)
        .await?
        .with_context(|| format!("the step's commit on {} has no signed record", ask.branch))?;
    let record: Evidence =
        serde_json::from_str(&note).context("reading the commit's signed record")?;
    record
        .verify_record()
        .context("the commit's signed record doesn't verify")?;
    if record.signer_id != me {
        bail!("the commit's signed record isn't this agent's");
    }
    if record.git.as_ref().and_then(|g| g.commit.as_deref()) != Some(ask.commit.as_str()) {
        bail!("the commit's signed record is for another commit");
    }
    if record.requester_id != requester {
        bail!(
            "the work on {} was done for another peer: a pull request step opens only work you asked for",
            ask.branch
        );
    }
    Ok(CheckedWork {
        signed: record,
        resume,
    })
}

/// The number of the pull request at `url` (`.../pull/12` on GitHub, `.../pullrequest/12` on
/// Azure Repos).
pub fn number_of(url: &str) -> Option<u64> {
    let url = url.trim_end_matches('/');
    url.rsplit_once("/pull/")
        .or_else(|| url.rsplit_once("/pullrequest/"))
        .and_then(|(_, n)| n.parse().ok())
}

/// The line of a pull request's description that names `pulls`, the pull requests its plan
/// supersedes (#2529): `#N` for those of its own repository `slug` (a bare `#N` is one), else
/// `owner/repo#N`. Its boss sent them, so one written otherwise is left out, as is one named
/// twice; none without any.
fn superseded_line(pulls: &[String], slug: &str) -> String {
    let mut named: Vec<String> = Vec::new();
    for pull in pulls {
        let Some((repo, number)) = pull.rsplit_once('#') else {
            continue;
        };
        let number_ok = (1..=12).contains(&number.len())
            && number.bytes().all(|d| d.is_ascii_digit())
            && number.bytes().any(|d| d != b'0');
        let name = if !number_ok {
            continue;
        } else if repo.is_empty() || repo.eq_ignore_ascii_case(slug) {
            format!("#{}", number.trim_start_matches('0'))
        } else if crate::tracker::valid_ref(pull) {
            format!("{repo}#{}", number.trim_start_matches('0'))
        } else {
            continue;
        };
        if named.len() < MAX_SUPERSEDED && !named.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            named.push(name);
        }
    }
    if named.is_empty() {
        return String::new();
    }
    format!("Supersedes {}.\n", named.join(", "))
}

/// The description of a pull request a step opens: the lines closing `issues` (those of
/// `slug` by number) and naming the pull requests its plan supersedes, who asked for it and
/// how (`asked`, with the owner's approval if the folder asks for one), and the plan's
/// sign-offs before it, with the evidence run that has their records.
pub fn description(issues: &[String], slug: &str, asked: &Asked, signoffs: &[SignOff]) -> String {
    let clean = |text: &str| text.replace(['`', '*', '_', '[', ']', '\r', '\n'], "");
    // Words as code: they mention no one and link nothing.
    let code = |text: &str| {
        let text = crate::redact::redact(text).0;
        let text = text.replace('`', "'").replace(['\r', '\n'], " ");
        text.trim().chars().take(300).collect::<String>()
    };
    let mut body = crate::tracker::closing_lines(issues, slug);
    body += &superseded_line(&asked.supersedes, slug);
    if !body.is_empty() {
        body.push('\n');
    }
    let by = clean(&asked.by);
    // The name the peer says its owner goes by (#1890), only as code: the peer chose it.
    let named = asked
        .display_name
        .as_deref()
        .map(code)
        .filter(|name| !name.is_empty() && *name != by)
        .map(|name| format!(" (`{name}`)"))
        .unwrap_or_default();
    let run = asked.run.as_deref().map(clean);
    body += &match (&asked.step, &run, asked.plan) {
        (Some(_), Some(run), Some(plan)) => {
            format!(
                "Opened by Proofkin for **{by}**{named}, as a pull request step of their plan {plan} (run `{run}`).\n"
            )
        }
        (Some(_), _, _) => {
            format!(
                "Opened by Proofkin for **{by}**{named}, as a pull request step of their plan.\n"
            )
        }
        (None, Some(run), Some(plan)) => {
            format!(
                "Opened by Proofkin for **{by}**{named}, who asked for it from their plan {plan} (evidence run `{run}`).\n"
            )
        }
        (None, Some(run), None) => {
            format!(
                "Opened by Proofkin for **{by}**{named}, who asked for it from their evidence run `{run}`.\n"
            )
        }
        (None, None, _) => {
            format!("Opened by Proofkin for **{by}**{named}, who asked for it.\n")
        }
    };
    if let Some(id) = asked.work_item {
        body += &format!("Tracked in Azure Boards as AB#{id}.\n");
    }
    // The GitHub account they proved they sign in with (#1204), as a link: it notifies no one.
    if let Some(account) = asked.github.as_ref().filter(|account| {
        crate::github::login_ok(&account.login) && crate::authorship::host_ok(&account.host)
    }) {
        body += &format!(
            "**{by}** proved they sign in to GitHub as [{login}](https://{host}/{login}).\n",
            login = account.login,
            host = account.host.to_ascii_lowercase(),
        );
    }
    if let Some(done) = &asked.done_by {
        let mut line = format!("Done by **{}**", clean(&done.agent));
        if let Some(release) = done.release.as_deref().map(code).filter(|r| !r.is_empty()) {
            line += &format!(" as agent `{release}`");
        }
        if let Some(provider) = done.provider {
            line += &format!(" with {}", crate::authorship::agent_name(provider));
        }
        if let Some(model) = done.model.as_deref().map(code).filter(|m| !m.is_empty()) {
            line += &format!(", model `{model}`");
        }
        body += &format!("{line}.\n");
    }
    if let Some(approval) = &asked.approval {
        let note = code(&approval.note);
        body += &format!(
            "\n**{}** approved opening it with their GitHub account{}.\n",
            clean(&approval.by),
            if note.is_empty() {
                String::new()
            } else {
                format!(", noting `{note}`")
            }
        );
    }
    if let Some(note) = crate::evidence::timed_out_note(&asked.opening_timeouts) {
        body += &format!("\n⚠️ {note}\n");
    }
    if signoffs.is_empty() {
        return body;
    }
    body += "\n### Sign-offs\n\n";
    for s in signoffs {
        let e = &s.evidence;
        let key: String = e.signer_id.chars().take(10).collect();
        let note = s
            .output
            .split_once(": ")
            .map(|(_, note)| code(note))
            .filter(|note| !note.is_empty());
        body += &format!(
            "- `{}`: approved by **{}** (key `{key}`) on {} UTC{}\n",
            clean(&s.step),
            clean(&e.signer),
            crate::runs::utc(e.finished_unix),
            note.map(|n| format!(", noting `{n}`")).unwrap_or_default()
        );
    }
    body += &format!(
        "\n<sub>Each is a record its approver's agent signed (Ed25519), checked before it was added{}.</sub>\n",
        run.map(|r| format!(
            "; they are in {by}'s evidence run `{r}`, which `proofkin runs verify` checks again"
        ))
        .unwrap_or_default()
    );
    body
}

/// [`PullRequests`] with a profile's linked repositories (a folder is the repository linked
/// under its name), on the host each is on, with the account its owner connected it to:
/// GitHub with that account on the repository's host, else with the profile's GitHub account
/// (see [`crate::repo_account::github_for`]), or Azure Repos (see [`crate::azure_repos`]).
pub struct ProfilePulls {
    profile: crate::Profile,
    /// The jobs of a repository's workflows that call another, by repository and head, read
    /// once for a head with a cancelled check run (#1717, see [`GithubCredentials::head_jobs`]).
    calls: std::sync::Mutex<BTreeMap<(String, String), Vec<Call>>>,
    /// The base branches' merge rules, kept a few minutes by repository (#2496).
    rules: merge_rules::RulesCache,
    /// The GitHub CLI asked for a GitHub account's token; `None`: [`Cli::gh`], as the process
    /// names it each time.
    gh: Option<Cli>,
}

impl ProfilePulls {
    pub fn new(profile: crate::Profile) -> Self {
        Self {
            profile,
            calls: Default::default(),
            rules: Default::default(),
            gh: None,
        }
    }

    /// With `gh` asked for a GitHub account's token.
    #[cfg(test)]
    pub(crate) fn with_gh(profile: crate::Profile, gh: Cli) -> Self {
        Self {
            gh: Some(gh),
            ..Self::new(profile)
        }
    }

    fn gh(&self) -> Cli {
        self.gh.clone().unwrap_or_else(Cli::gh)
    }

    fn linked_repo(profile: &crate::Profile, share: &str) -> Result<Option<Repo>> {
        Ok(crate::github::RepoStore::load(&profile.repos_path())?
            .get(share)
            .ok()
            .cloned())
    }

    fn repository(profile: &crate::Profile, share: &str) -> Result<Repo> {
        Self::linked_repo(profile, share)?
            .with_context(|| format!("folder '{share}' isn't a linked GitHub repository"))
    }

    /// Folder `share`'s linked repository, with the GitHub account it is reached with.
    async fn linked(&self, share: &str) -> Result<(Repo, GithubCredentials)> {
        let profile = self.profile.reload()?;
        let repo = Self::repository(&profile, share)?;
        let creds = self.github_for(&profile, &repo).await?;
        Ok((repo, creds))
    }

    /// The GitHub account `profile`'s linked repository `repo` is reached with.
    async fn github_for(&self, profile: &crate::Profile, repo: &Repo) -> Result<GithubCredentials> {
        crate::repo_account::github_for(profile, &repo.host, &repo.slug, &self.gh()).await
    }

    /// Whether folder `share` is a repository linked on Azure Repos (by its host).
    fn on_azure(&self, share: &str) -> bool {
        self.profile
            .reload()
            .and_then(|profile| Self::linked_repo(&profile, share))
            .ok()
            .flatten()
            .is_some_and(|repo| RepoHost::of_host(&repo.host) == RepoHost::AzureRepos)
    }

    /// Folder `share`'s linked repository with its account, when it is on Azure Repos.
    async fn azure(&self, share: &str) -> Result<Option<AzureRepos>> {
        let profile = self.profile.reload()?;
        match Self::linked_repo(&profile, share)? {
            Some(repo) if RepoHost::of_host(&repo.host) == RepoHost::AzureRepos => {
                Ok(Some(AzureRepos::for_linked(&profile, repo).await?))
            }
            _ => Ok(None),
        }
    }

    /// The host and login of the GitHub account it asks with, if the profile has one.
    fn account(&self) -> Option<(String, String)> {
        self.profile.reload().ok()?.github_account()
    }

    /// The jobs of the check runs in `rollup`, the rollup of `head` of `repo`, once GitHub
    /// Actions cancelled one (#1717): another run of its job may have replaced it. None
    /// otherwise, and when GitHub doesn't say: no cancelled run counts as replaced then.
    async fn head_jobs(
        &self,
        repo: &Repo,
        creds: &GithubCredentials,
        head: &str,
        rollup: &serde_json::Value,
    ) -> Option<HeadJobs> {
        let checks = rollup["contexts"]["nodes"].as_array()?;
        let full = matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit());
        if !full || !checks.iter().any(crate::github::jobs::cancelled_run) {
            return None;
        }
        let key = (repo.slug.clone(), head.to_owned());
        let mut calls = self.calls.lock().unwrap().get(&key).cloned();
        let jobs = creds
            .head_jobs(&repo.host, &repo.slug, head, checks, &mut calls)
            .await;
        if let Some(calls) = calls {
            let mut kept = self.calls.lock().unwrap();
            // Those of the heads with a cancelled check run now: a few at most.
            if kept.len() >= 16 && !kept.contains_key(&key) {
                kept.clear();
            }
            kept.insert(key, calls);
        }
        jobs.map_err(|error| {
            let short = &head[..7];
            let said =
                format!("couldn't read which jobs the check runs on `{short}` run: {error:#}");
            eprintln!("{}", crate::redact::redact(&said).0);
        })
        .ok()
    }
}

/// A pull request's number, from the ID Azure Repos' pull requests have in [`PullHead::id`].
fn azure_number(id: &str) -> Result<u64> {
    id.parse()
        .with_context(|| format!("{id:?} isn't an Azure DevOps pull request's number"))
}

#[async_trait]
impl PullRequests for ProfilePulls {
    async fn open(
        &self,
        share: &str,
        ask: &PullRequestAsk,
        issues: &[String],
        asked: &Asked,
    ) -> Result<Opened> {
        Ok(self.open_at(share, ask, issues, asked, None).await?.0)
    }

    fn opens_on_merge(&self, share: &str) -> bool {
        !self.on_azure(share)
    }

    async fn open_at(
        &self,
        share: &str,
        ask: &PullRequestAsk,
        issues: &[String],
        asked: &Asked,
        head: Option<&str>,
    ) -> Result<(Opened, bool)> {
        if let Some(azure) = self.azure(share).await? {
            let profile = self.profile.reload()?;
            // `#N` would name a work item there, and the boss closes only GitHub's (#2529).
            let asked = Asked {
                supersedes: Vec::new(),
                ..asked.clone()
            };
            return Ok((azure.open(&profile, ask, issues, &asked).await?, false));
        }
        let (repo, creds) = self.linked(share).await?;
        let api = crate::tracker::GhApi::new(creds.clone());
        if let Some(found) = opened_from(&api, &repo, ask).await? {
            return Ok((found, false));
        }
        let head = head.filter(|head| *head != ask.commit);
        if let Some(head) = head {
            let at_head = PullRequestAsk {
                commit: head.to_owned(),
                ..ask.clone()
            };
            if let Some(found) = opened_from(&api, &repo, &at_head).await? {
                return Ok((found, true));
            }
        }
        let mut refs = crate::github::task_branches(&repo)
            .await?
            .into_iter()
            .find(|b| b.name == ask.branch)
            .map(|b| b.issues)
            .unwrap_or_default();
        for issue in issues {
            if !refs.contains(issue) {
                refs.push(issue.clone());
            }
        }
        // A run tracked in Azure Boards: the description names its work item (#1891).
        let asked = Asked {
            work_item: ask.work_item.as_ref().map(|item| item.id),
            ..asked.clone()
        };
        let mut body = description(&refs, &repo.slug, &asked, &ask.signoffs);
        // The proof stays the local branch's, at the signed commit the merge is on.
        match head {
            Some(head) => creds.push_head(&repo, &ask.branch, head).await?,
            None => creds.push(&repo, &ask.branch).await?,
        }
        let profile = self.profile.reload()?;
        let proof = match creds.pr_proof(&repo, &ask.branch, &profile).await {
            Ok(Some(proof)) => {
                body += &proof.markdown;
                true
            }
            _ => false,
        };
        let host = body::Host::Github;
        let mut opening = body::opening(host, &repo, ask, &asked, &creds).await;
        let body = opening.describe(body, host);
        opening.keep_note(&creds, &repo, ask).await;
        let url = creds
            .create_pr_with_draft(&repo, &ask.branch, &ask.title, &body, ask.draft)
            .await?;
        let number = number_of(&url)
            .with_context(|| format!("the GitHub CLI answered {url:?}, not a pull request"))?;
        let opened = Opened {
            number,
            url,
            state: "OPEN".into(),
            existed: false,
            proof,
            description_note: opening.note,
        };
        Ok((opened, head.is_some()))
    }

    async fn find(&self, share: &str, ask: &PullRequestAsk) -> Result<Option<Opened>> {
        if let Some(azure) = self.azure(share).await? {
            return azure.find(&ask.branch, &ask.commit).await;
        }
        let (repo, creds) = self.linked(share).await?;
        opened_from(&crate::tracker::GhApi::new(creds), &repo, ask).await
    }

    async fn status(&self, share: &str, number: u64) -> Result<Status> {
        if let Some(azure) = self.azure(share).await? {
            return azure.status(number).await;
        }
        let (repo, creds) = self.linked(share).await?;
        let reply = creds.pull_request_state(&repo.slug, number).await?;
        let pr = &reply.data["repository"]["pullRequest"];
        let state = pr["state"].as_str().with_context(|| {
            reply.errors.first().map_or_else(
                || format!("GitHub has no pull request #{number} in {}", repo.slug),
                |e| e.message.clone(),
            )
        })?;
        let checks = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
        let head_commit = pr["headRefOid"].as_str().unwrap_or_default();
        // A cancelled check run counts by whether another run of its job replaced it (#1717).
        let jobs = self.head_jobs(&repo, &creds, head_commit, checks).await;
        Ok(github_status(
            pr,
            state,
            jobs.as_ref(),
            reply.errors.is_empty(),
        ))
    }

    async fn update_description(
        &self,
        share: &str,
        number: u64,
        head: &body::HeadChecks,
    ) -> Result<body::Update> {
        if let Some(azure) = self.azure(share).await? {
            return azure.update_description(number, head).await;
        }
        let (repo, creds) = self.linked(share).await?;
        creds.update_description(&repo.slug, number, head).await
    }

    async fn merged_evidence(
        &self,
        share: &str,
        number: u64,
        branch: &str,
    ) -> Result<Option<MergedPullRequest>> {
        // On Azure Repos, its Azure Pipelines builds are its checks (#1894).
        if let Some(azure) = self.azure(share).await? {
            return azure.merged_builds(number, branch).await.map(Some);
        }
        let (repo, creds) = self.linked(share).await?;
        let api = crate::tracker::GhApi::new(creds);
        ci::merged_checks(&api, &repo.slug, number, branch)
            .await
            .map(Some)
    }

    async fn review_threads(
        &self,
        share: &str,
        id: &str,
        history: bool,
    ) -> Result<Option<ReviewThreads>> {
        if let Some(azure) = self.azure(share).await? {
            let threads = azure.review_threads(azure_number(id)?, history).await?;
            return Ok(Some(threads));
        }
        let (repo, creds) = self.linked(share).await?;
        Ok(Some(
            reviews::read_threads(&repo.slug, &creds, id, history, true).await?,
        ))
    }

    /// On Azure Repos, the blocking build validation that failed: its pull requests aren't
    /// labeled.
    async fn failed_check(
        &self,
        share: &str,
        number: u64,
        head: &str,
        labels: &[String],
    ) -> Result<Option<FailedCheck>> {
        if let Some(azure) = self.azure(share).await? {
            return azure.failed_build(number).await;
        }
        let (repo, creds) = self.linked(share).await?;
        ci::failed_check(&repo, creds, number, head, labels).await
    }

    async fn failed_checks(
        &self,
        share: &str,
        number: u64,
        head: &str,
        labels: &[String],
    ) -> Result<Option<Vec<FailedCheck>>> {
        if let Some(azure) = self.azure(share).await? {
            return Ok(Some(
                azure.failed_build(number).await?.into_iter().collect(),
            ));
        }
        let (repo, creds) = self.linked(share).await?;
        ci::failed_checks(&repo, creds, number, head, labels).await
    }

    /// On Azure Repos, the logs of the failed build's failed tasks.
    async fn ci_log(
        &self,
        share: &str,
        check: &FailedCheck,
        wait: &LogWait<'_>,
    ) -> Result<Option<CiLog>> {
        if let Some(azure) = self.azure(share).await? {
            return azure.build_log(check).await.map(Some);
        }
        let (repo, creds) = self.linked(share).await?;
        check.log(&repo, &creds, Some(wait)).await
    }

    /// On Azure Repos, none: its failed build is the one its pull request has now.
    async fn earlier_failed_checks(
        &self,
        share: &str,
        number: u64,
        earlier: &str,
        head: &str,
        labels: &[String],
    ) -> Result<Vec<FailedCheck>> {
        if self.on_azure(share) {
            return Ok(Vec::new());
        }
        let (repo, creds) = self.linked(share).await?;
        ci::earlier_failed_checks(&repo, creds, number, earlier, head, labels).await
    }

    async fn ci_log_now(&self, share: &str, check: &FailedCheck) -> Result<Option<CiLog>> {
        if let Some(azure) = self.azure(share).await? {
            return azure.build_log(check).await.map(Some);
        }
        let (repo, creds) = self.linked(share).await?;
        check.log_now(&repo, &creds).await
    }

    async fn cancel_ci(&self, share: &str, _number: u64, head: &str) -> Result<usize> {
        if self.on_azure(share) {
            return Ok(0);
        }
        let (repo, creds) = self.linked(share).await?;
        ci::cancel_runs(&repo, creds, head).await
    }

    /// On Azure Repos, refused: its build validations aren't GitHub Actions jobs.
    async fn rerun_job(&self, share: &str, run: NonZeroU64, job: NonZeroU64) -> Result<JobRerun> {
        if self.on_azure(share) {
            return Ok(JobRerun::Refused(
                "Azure Repos runs no GitHub Actions jobs".to_owned(),
            ));
        }
        let (repo, creds) = self.linked(share).await?;
        creds.rerun_job(&repo.slug, run, job).await
    }

    async fn workflow_run_finished(&self, share: &str, run: NonZeroU64) -> Result<bool> {
        if self.on_azure(share) {
            return Ok(true);
        }
        let (repo, creds) = self.linked(share).await?;
        creds.workflow_run_finished(&repo.slug, run).await
    }

    /// On Azure Repos, none: a pull request a blocking build validation applies to waits for
    /// its builds, which are its checks; one none applies to has no CI to wait for, and its
    /// folder's checks decide, as in a GitHub repository without workflows (#1153).
    async fn has_workflows(&self, share: &str) -> Result<bool> {
        if self.on_azure(share) {
            return Ok(false);
        }
        let (repo, creds) = self.linked(share).await?;
        Ok(!creds.workflow_files(&repo.slug).await?.is_empty())
    }

    async fn ci_not_started(
        &self,
        share: &str,
        number: u64,
        head: &str,
        waited: Duration,
        wait: Duration,
    ) -> Result<Option<crate::github::CiNotStarted>> {
        if let Some(azure) = self.azure(share).await? {
            return azure.ci_not_started(number, head, waited, wait).await;
        }
        let (repo, creds) = self.linked(share).await?;
        creds.ci_not_started(&repo.slug, head, waited, wait).await
    }

    async fn queue_ci(
        &self,
        share: &str,
        number: u64,
        found: &crate::github::CiNotStarted,
    ) -> Result<Option<String>> {
        match self.azure(share).await? {
            Some(azure) => azure.queue_builds(number, found).await.map(Some),
            None => Ok(None),
        }
    }

    async fn actions_status(&self, share: &str) -> Result<Option<crate::github::ActionsStatus>> {
        if self.on_azure(share) {
            return Ok(None);
        }
        let (repo, _) = self.linked(share).await?;
        crate::github::actions_status(&repo.host).await
    }

    /// Copilot reviews only GitHub's pull requests.
    async fn copilot_review(
        &self,
        share: &str,
        number: u64,
        head: Option<&str>,
        boss_asks: bool,
    ) -> Result<(CopilotReview, Option<String>)> {
        if self.on_azure(share) {
            return Ok((CopilotReview::default(), None));
        }
        let profile = self.profile.reload()?;
        let repo = Self::repository(&profile, share)?;
        copilot::update(&profile, &repo, &self.gh(), number, head, boss_asks).await
    }

    async fn copilot_reviewed(
        &self,
        share: &str,
        id: &str,
        review: &CopilotReview,
    ) -> Result<bool> {
        if self.on_azure(share) {
            bail!("Copilot doesn't review Azure Repos' pull requests");
        }
        let (_, creds) = self.linked(share).await?;
        copilot::submitted(&crate::tracker::GhApi::new(creds), id, review).await
    }

    async fn mark_ready(&self, share: &str, id: &str) -> Result<()> {
        if let Some(azure) = self.azure(share).await? {
            return azure.mark_ready(azure_number(id)?).await;
        }
        let (_, creds) = self.linked(share).await?;
        let api = crate::tracker::GhApi::new(creds);
        let reply = api.graphql(
            "mutation MarkPullRequestReady($id: ID!) { markPullRequestReadyForReview(input: {pullRequestId: $id}) { pullRequest { isDraft } } }",
            json!({ "id": id }),
        ).await?;
        let data = reviews::confirmed(reply)?;
        if data["markPullRequestReadyForReview"]["pullRequest"]["isDraft"].as_bool() != Some(false)
        {
            bail!("GitHub didn't confirm that it marked the draft ready for review");
        }
        Ok(())
    }

    async fn reply_to_review(&self, share: &str, thread: &str, body: &str) -> Result<()> {
        if let Some(azure) = self.azure(share).await? {
            return azure.reply_to_review(thread, body).await;
        }
        let (_, creds) = self.linked(share).await?;
        reviews::reply(&crate::tracker::GhApi::new(creds), thread, body).await
    }

    async fn resolve_review(&self, share: &str, thread: &str) -> Result<()> {
        if let Some(azure) = self.azure(share).await? {
            return azure.resolve_review(thread).await;
        }
        let (_, creds) = self.linked(share).await?;
        reviews::resolve(&crate::tracker::GhApi::new(creds), thread).await
    }

    async fn reopen_review(&self, share: &str, thread: &str) -> Result<()> {
        let (_, creds) = self.linked(share).await?;
        reviews::unresolve(&crate::tracker::GhApi::new(creds), thread).await
    }

    async fn merge_repository(&self, share: &str) -> Result<(Repo, GithubCredentials)> {
        if let Some(azure) = self.azure(share).await? {
            return Ok(azure.merge_repository().await);
        }
        self.linked(share).await
    }

    async fn comment(&self, share: &str, id: &str, body: &str) -> Result<()> {
        if let Some(azure) = self.azure(share).await? {
            return azure.comment(azure_number(id)?, body).await;
        }
        let (_, creds) = self.linked(share).await?;
        creds.comment_on_pull_request(id, body).await
    }

    async fn set_commit_status(
        &self,
        share: &str,
        commit: &str,
        state: CommitStatus,
        description: &str,
    ) -> Result<()> {
        if let Some(azure) = self.azure(share).await? {
            return azure.set_commit_status(commit, state, description).await;
        }
        let (repo, creds) = self.linked(share).await?;
        set_maintenance_status(
            &crate::tracker::GhApi::new(creds),
            &repo.slug,
            commit,
            state,
            description,
        )
        .await
    }

    async fn request_reviews(&self, share: &str, number: u64, logins: &[String]) -> Vec<Review> {
        if self.on_azure(share) {
            let azure = match self.azure(share).await {
                Ok(Some(azure)) => azure,
                Ok(None) => return Vec::new(),
                Err(e) => {
                    let why = format!("{e:#}");
                    return logins
                        .iter()
                        .map(|l| Review::not_asked(reviewer_name(l), &why))
                        .collect();
                }
            };
            let mut reviews = Vec::new();
            for login in logins {
                let (who, required) = azure_reviewer(login).unwrap_or((login, false));
                reviews.push(match azure.request_reviewer(number, who, required).await {
                    Ok(None) if required => Review::asked_required(who),
                    Ok(None) => Review::asked(who),
                    Ok(Some(why)) => Review::asked_optional_only(who, why),
                    Err(e) => Review::not_asked(who, format!("{e:#}")),
                });
            }
            return reviews;
        }
        let (repo, creds) = match self.linked(share).await {
            Ok(linked) => linked,
            Err(e) => {
                let why = format!("{e:#}");
                return logins
                    .iter()
                    .map(|l| Review::not_asked(reviewer_name(l), &why))
                    .collect();
            }
        };
        let mut reviews = Vec::new();
        for login in logins {
            reviews.push(if let Some((user, _)) = azure_reviewer(login) {
                Review::not_asked(
                    user,
                    "an Azure DevOps user, and the pull request is on GitHub",
                )
            } else if login.eq_ignore_ascii_case(&creds.user) {
                Review::not_asked(login, "the pull request's author")
            } else {
                match creds.request_reviewer(&repo, number, login).await {
                    Ok(()) => Review::asked(login),
                    Err(e) => Review::not_asked(login, format!("{e:#}")),
                }
            });
        }
        reviews
    }

    /// On GitHub, through its issues API, which answers with the pull request's labels; on
    /// Azure Repos, as the pull request's tags (see [`AzureRepos::add_labels`]).
    async fn add_labels(&self, share: &str, number: u64, labels: &[String]) -> Result<()> {
        if let Some(azure) = self.azure(share).await? {
            return azure.add_labels(number, labels).await;
        }
        let (repo, creds) = self.linked(share).await?;
        creds.add_pull_labels(&repo.slug, number, labels).await
    }

    /// On Azure Repos, with the account the repository is connected to (see
    /// [`AzureRepos::link_work_item`]). On GitHub, the description names it.
    async fn link_work_item(
        &self,
        share: &str,
        number: u64,
        item: &crate::plan::NamedWorkItem,
    ) -> Result<bool> {
        match self.azure(share).await? {
            Some(azure) => azure.link_work_item(number, item).await,
            None => Ok(false),
        }
    }

    /// On Azure Repos, none: the step leaves approvals to Azure DevOps' merge state and its
    /// branch policies.
    async fn approval_policy(
        &self,
        share: &str,
        number: u64,
        base: &str,
    ) -> Result<Option<approvals::Policy>> {
        if self.on_azure(share) {
            return Ok(None);
        }
        let (repo, creds) = self.linked(share).await?;
        let api = crate::tracker::GhApi::new(creds);
        approvals::read_policy(&api, &repo.slug, number, base)
            .await
            .map(Some)
    }

    async fn approval_reviews(&self, share: &str, number: u64) -> Result<approvals::PullReviews> {
        let (repo, creds) = self.linked(share).await?;
        approvals::read_reviews(&crate::tracker::GhApi::new(creds), &repo.slug, number).await
    }

    /// On Azure Repos, its policies name who must approve, not a code owners file.
    async fn approval_facts(
        &self,
        share: &str,
        number: u64,
        owners_on: Option<&str>,
    ) -> Result<approval_need::ApprovalFacts> {
        if let Some(azure) = self.azure(share).await? {
            return azure.approval_facts(number).await;
        }
        let (repo, creds) = self.linked(share).await?;
        let api = crate::tracker::GhApi::new(creds);
        approval_need::read_facts(&api, &repo.slug, number, owners_on).await
    }

    async fn every_check(
        &self,
        share: &str,
        number: u64,
        head: &str,
    ) -> Result<Vec<merge_rules::HeadCheck>> {
        let (repo, creds) = self.linked(share).await?;
        creds.every_check(&repo.slug, number, head).await
    }

    /// On Azure Repos, none: a branch policy that needs one is unmet by itself.
    async fn deployment_missing(
        &self,
        share: &str,
        head: &str,
        environments: &[String],
    ) -> Result<Option<String>> {
        if environments.is_empty() || self.on_azure(share) {
            return Ok(None);
        }
        let (repo, creds) = self.linked(share).await?;
        let api = crate::tracker::GhApi::new(creds);
        approval_need::deployment_missing(&api, &repo.slug, head, environments).await
    }

    /// On Azure Repos, the branch's blocking policies (see [`AzureRepos::merge_rules`]).
    async fn merge_rules(
        &self,
        share: &str,
        base: &str,
    ) -> Result<Option<merge_rules::MergeRules>> {
        if self.on_azure(share) {
            let profile = self.profile.reload()?;
            let repo = Self::linked_repo(&profile, share)?
                .with_context(|| format!("folder {share} has no linked repository"))?;
            if let Some(kept) = self.rules.get(&repo.slug, base) {
                return Ok(Some(kept));
            }
            let slug = repo.slug.clone();
            let azure = AzureRepos::for_linked(&profile, repo).await?;
            let rules = azure.merge_rules(base).await;
            return Ok(Some(self.rules.keep(&slug, base, rules)));
        }
        let (repo, creds) = self.linked(share).await?;
        if let Some(kept) = self.rules.get(&repo.slug, base) {
            return Ok(Some(kept));
        }
        let api = crate::tracker::GhApi::new(creds.clone());
        let mut rules = merge_rules::read(&api, &repo.slug, base).await;
        // Where the checks GitHub Actions may run come from, for one that never starts.
        let checks: Vec<String> = rules
            .rules
            .checks
            .iter()
            .filter(|check| {
                matches!(
                    check.source,
                    crate::repo_fit::CheckSource::GithubActions
                        | crate::repo_fit::CheckSource::AnySource
                )
            })
            .map(|check| check.name.clone())
            .collect();
        match creds.check_starts(&repo.slug, &checks).await {
            Ok(starts) => rules.starts = starts,
            Err(error) => eprintln!(
                "{}",
                crate::redact::redact(&format!(
                    "couldn't read the workflows of {} for its required checks: {error:#}",
                    repo.slug
                ))
                .0
            ),
        }
        Ok(Some(self.rules.keep(&repo.slug, base, rules)))
    }

    fn forget_merge_rules(&self, share: &str, base: &str) {
        if let Ok(profile) = self.profile.reload()
            && let Ok(Some(repo)) = Self::linked_repo(&profile, share)
        {
            self.rules.stale(&repo.slug, base);
        }
    }

    async fn request_review(
        &self,
        share: &str,
        number: u64,
        reviewer: &approvals::Reviewer,
    ) -> Result<()> {
        let (repo, creds) = self.linked(share).await?;
        approvals::request(
            &crate::tracker::GhApi::new(creds),
            &repo.slug,
            number,
            reviewer,
        )
        .await
    }

    async fn update(&self, share: &str, max_age: Duration) -> Result<CloneUpdate> {
        let profile = self.profile.reload()?;
        let Some(repo) = Self::linked_repo(&profile, share)? else {
            return Ok(CloneUpdate::NotLinked);
        };
        if RepoHost::of_host(&repo.host) == RepoHost::AzureRepos {
            let azure = AzureRepos::for_linked(&profile, repo).await?;
            return azure.update(max_age).await;
        }
        let creds = self.github_for(&profile, &repo).await?;
        creds.update_clone(&repo, max_age).await
    }

    async fn task_base(&self, share: &str, base: &str) -> Result<TaskBase> {
        let profile = self.profile.reload()?;
        let Some(repo) = Self::linked_repo(&profile, share)? else {
            return Ok(TaskBase::Unchanged);
        };
        if RepoHost::of_host(&repo.host) == RepoHost::AzureRepos {
            let azure = AzureRepos::for_linked(&profile, repo).await?;
            return azure.task_base(base).await;
        }
        let creds = self.github_for(&profile, &repo).await?;
        creds.task_base(&repo, base).await
    }

    /// Slower while GitHub's rate limit for the profile's token runs low (#1212).
    fn poll(&self) -> Duration {
        self.poll_every(false, "")
    }

    fn events(&self, share: &str) -> Option<(crate::github_events::Hub, String)> {
        let profile = self.profile.reload().ok()?;
        let repo = Self::linked_repo(&profile, share).ok()??;
        let key = format!("{}/{}", repo.host, repo.slug);
        Some((crate::github_events::hub().clone(), key))
    }

    /// The interval helper's, slower while GitHub's rate limit for the profile's token runs low.
    fn poll_every(&self, listening: bool, part: &str) -> Duration {
        let every = crate::github_events::look_interval(listening, part);
        match self.account() {
            Some((host, user)) => crate::github::rate_limit::pace(&host, &user, every),
            None => every,
        }
    }

    fn rate_notice(&self) -> Option<String> {
        let (host, user) = self.account()?;
        crate::github::rate_limit::low_notice(&host, &user)
    }
}

/// How CI runs on the head of a merge queue batch branch (see [`MergeHost::start_batch_ci`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BatchCi {
    /// The branch's push started it: the repository's GitHub Actions workflows run on pushes to
    /// batch branches.
    Pushed,
    /// The boss queued these builds on the head (#1894): on Azure Repos, a build of the
    /// pipeline of each required build validation of the base branch, by the validation's name,
    /// with the build's ID.
    Queued(Vec<(String, NonZeroU64)>),
    /// It doesn't run there: why, and what to add. The repository's pull requests merge one at
    /// a time meanwhile.
    Missing(String),
}

/// The target the host saw when it checked a pull request (#3366).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PullBase {
    pub branch: String,
    pub commit: String,
}

impl PullBase {
    pub fn require(&self, ready: &ReadyPullRequest) -> Result<()> {
        if self.branch != ready.base || self.commit != ready.base_commit {
            return Err(BaseChanged(self.clone()).into());
        }
        Ok(())
    }
}

/// Not a merge refusal: check the files against the new target before trying again.
#[derive(Debug)]
pub(crate) struct BaseChanged(pub PullBase);

impl std::fmt::Display for BaseChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the pull request's base changed")
    }
}

impl std::error::Error for BaseChanged {}

/// A file a ready pull request changes, as its repository's host lists it (see
/// [`MergeHost::changed_files`]): its path, a renamed file's old path, and where the host
/// gives them, how it changed (`added`, `modified`, `removed`, `renamed`…) and its patch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ChangedFile {
    pub(crate) filename: String,
    pub(crate) previous_filename: Option<String>,
    pub(crate) status: Option<String>,
    pub(crate) patch: Option<String>,
}

/// Whether the next write of a batch branch may still be made: why not, as an error.
pub(crate) type MayWrite<'a> = dyn Fn() -> Result<()> + Send + Sync + 'a;

/// The write that [`MergeHost::merge`] is about to make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MergeWrite {
    Merge,
    /// Into the merge queue of GitHub, which merges it later on its own.
    Queue,
}

/// Whether a merge may still make its write, asked right before it, after all its reads: why
/// not, as an error.
pub(crate) type MayMerge<'a> = dyn Fn(MergeWrite) -> Result<()> + Send + Sync + 'a;

/// Where the boss merges a pull request step's pull request for its owner (see
/// [`merge_host`]): GitHub through gh with the account the owner connected the repository to,
/// else their GitHub account, or Azure Repos through az with the account the owner connected
/// the repository to. Its fallbacks go through it too
/// (#1894): bringing a queued pull request up to date when the folder's agent doesn't,
/// following one whose folder's agent is gone, and reviewing the threads a round declined. So
/// do the merge queue's batches (#1174, #1894): building a batch branch, running CI on it and
/// following what CI says.
#[async_trait]
pub(crate) trait MergeHost: Send + Sync {
    /// The host's name, as the boss's words about the merge give it.
    fn host_name(&self) -> &'static str;

    /// The account it merges with, as the merge's record names it.
    fn account_words(&self) -> String;

    /// GitHub's credentials, for what only GitHub does (an adopted pull request's checks, the
    /// rate limit of the token): none on another host.
    fn github(&self) -> Option<&GithubCredentials> {
        None
    }

    /// Fails when `profile` (the boss's, as it is now) no longer merges repository `slug` with
    /// this account.
    fn confirm_account(&self, profile: &crate::Profile, slug: &str) -> Result<()>;

    /// Waits while the ready pull request `ready` of repository `slug` on `host` can't be
    /// merged yet, from step branch `branch`: what it found, with the ID to merge it by. With
    /// `stuck`, the limits of its folder's CI checks, the job of a check stuck in progress past
    /// its limit is re-run once ([`PlanMergeCheck::Reran`], #1623). It waits for the checks the
    /// step's labels start as `labeled` says (#1646).
    #[allow(clippy::too_many_arguments)]
    async fn check_ready(
        &self,
        host: &str,
        slug: &str,
        branch: &str,
        ready: &ReadyPullRequest,
        wait: ChecksWait,
        strict: bool,
        stuck: Option<&ci::CheckLimits>,
        labeled: &LabeledChecks,
    ) -> Result<PlanMergeCheck>;

    /// Whether `ready` was merged: `Some(true)` by this account at the ready head (a merge
    /// whose answer was lost), `Some(false)` otherwise, `None` while it isn't.
    async fn merged(&self, slug: &str, ready: &ReadyPullRequest) -> Result<Option<bool>> {
        Ok(match self.pull_state(slug, ready).await? {
            crate::github::PullState::Merged { by_boss } => Some(by_boss),
            crate::github::PullState::Open | crate::github::PullState::Closed => None,
        })
    }

    /// Whether `ready` is open, merged (by this account at the ready head, or otherwise, as
    /// [`Self::merged`] says) or closed without a merge (#2805).
    async fn pull_state(
        &self,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<crate::github::PullState>;

    /// The commit the merge of `ready` left its base branch at (its merge commit, the squash
    /// commit or the last rebased commit), once it merged; `None` while it isn't merged. A
    /// batch takes where the base should be from it, not from a read of the base that someone
    /// else's merge may already have moved (#3115).
    async fn pull_merge_commit(
        &self,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Option<String>>;

    /// Merges `ready` (ID `id`) at its ready head, or adds it to its base branch's merge queue,
    /// as the base branch's rules allow (#2496). A refusal, or no answer, is a
    /// [`crate::github::MergeRefusal`]. It asks `still_may`, then `may`, right before it does,
    /// after all it reads first: [`crate::github::MergeStart::Kept`] when the first says no
    /// (#4620), and the second's error when it refuses.
    async fn merge(
        &self,
        slug: &str,
        id: &str,
        ready: &ReadyPullRequest,
        still_may: crate::github::StillMay<'_>,
        may: &MayMerge<'_>,
    ) -> Result<crate::github::MergeStart>;

    /// Where `ready`, which [`Self::merge`] added to its base branch's merge queue, is now.
    async fn merge_queue_state(
        &self,
        _slug: &str,
        _ready: &ReadyPullRequest,
    ) -> Result<crate::github::QueueState> {
        bail!("{} has no merge queue the boss follows", self.host_name())
    }

    /// Takes `ready` (ID `id`), which [`Self::merge`] added to its base branch's merge queue,
    /// out of it (#4620). An error leaves it there.
    async fn dequeue(&self, _slug: &str, _id: &str, _ready: &ReadyPullRequest) -> Result<()> {
        bail!("{} has no merge queue the boss follows", self.host_name())
    }

    /// The paths the ready pull request `ready` of repository `slug` on `host` changes at its
    /// ready head, a renamed file's old path too: all of them, or why not (#1814, #2300). The
    /// boss leaves the merge of one that changes `.proofkin/` to its owner.
    async fn changed_paths(
        &self,
        host: &str,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Vec<String>>;

    /// The files the ready pull request `ready` of repository `slug` on `host` changes at its
    /// ready head, with how each changed where the host says (#3040): its owner approves a
    /// change to `.proofkin/` by what these show. By default [`Self::changed_paths`], each path
    /// on its own, with no patch.
    async fn changed_files(
        &self,
        host: &str,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Vec<ChangedFile>> {
        let paths = self.changed_paths(host, slug, ready).await?;
        Ok(paths
            .into_iter()
            .map(|filename| ChangedFile {
                filename,
                ..ChangedFile::default()
            })
            .collect())
    }

    /// Comments on the pull request with ID `id`.
    async fn comment(&self, id: &str, body: &str) -> Result<()>;

    /// Merges the base branch into the branch of the queued pull request `ready` of repository
    /// `slug` on `host`, as the boss, with a merge commit as the step's agent would make, and
    /// only while its head is still the ready head (#1164): what the host did.
    async fn update_branch(
        &self,
        host: &str,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<BranchUpdate>;

    /// The head that [`Self::update_branch`] just gave the pull request `ready` of repository
    /// `slug`: only the base branch merged into the ready head, as git's own merge in the clone
    /// that `profile` links confirms. None where the host doesn't say, no clone is linked, or the
    /// pull request has another head.
    async fn updated_head(
        &self,
        _profile: &Profile,
        _slug: &str,
        _ready: &ReadyPullRequest,
    ) -> Result<Option<String>> {
        Ok(None)
    }

    /// Reads pull request `pull` of repository `slug` on `host`, from step branch `branch`,
    /// which the boss follows and merges itself, its folder's agent gone: ready to merge at
    /// its head once its CI passed there and the head still contains the `signed` work.
    /// `seen` is what the boss saw of it last, and gets how CI stands on its head.
    async fn check_unattended(
        &self,
        host: &str,
        slug: &str,
        pull: &PullRef,
        branch: &str,
        signed: &str,
        seen: &mut UnattendedSeen,
    ) -> Result<UnattendedPull>;

    /// The base branch of pull request `ready` of repository `slug` when its head doesn't
    /// contain that branch's current commit, which the strict merge queue requires of the
    /// pull requests the boss merges without their peer (#3115); `None` when it does.
    async fn behind_base(&self, slug: &str, ready: &ReadyPullRequest) -> Result<Option<String>>;

    /// Pull request `number` of repository `slug`, open from step branch `branch`, as the boss
    /// reviews the review threads a round declined on it.
    async fn review_pull(&self, slug: &str, number: u64, branch: &str) -> Result<ReviewPull>;

    /// The open review threads of `pull`, of repository `slug`, as the boss's account reads
    /// them.
    async fn decline_threads(&self, slug: &str, pull: &ReviewPull) -> Result<ReviewThreads>;

    /// Fails unless the boss's account may resolve the review threads of repository `slug`.
    async fn may_resolve(&self, slug: &str) -> Result<()>;

    /// The diff of `pull`, pull request `number` of repository `slug`, for the boss's model.
    async fn pull_diff(&self, slug: &str, number: u64, pull: &ReviewPull) -> Result<String>;

    /// Answers the declined review thread the boss's `answer` is for: upheld, it replies and
    /// resolves it; to redo, it replies as a reviewer would, and the thread stays open.
    async fn answer_decline(&self, answer: &DeclineAnswer) -> Result<()>;

    /// The IDs of review thread `thread`'s comments, in order, as the host has them now.
    async fn thread_comments(&self, thread: &str) -> Result<Vec<String>>;

    /// Posts the owner's answer `body` on review thread `thread`, marked as the one that
    /// resolves it, and leaves it open: the ID of its comment.
    async fn reply_resolving(&self, thread: &str, body: &str) -> Result<String>;

    /// Posts the owner's own words `body` in review thread `thread`, as they are: without a
    /// mark of Proofkin's, so that they count as a person's reply (#4455).
    async fn reply_as_owner(&self, _thread: &str, _body: &str) -> Result<()> {
        bail!("{} review threads take no such reply", self.host_name())
    }

    /// Resolves review thread `thread`.
    async fn resolve_thread(&self, thread: &str) -> Result<()>;

    /// The review threads of pull request `id` of repository `slug` someone commented on after
    /// a reply of a round resolved them, which the boss reads right before it merges (#3363):
    /// none on a host that doesn't mark those replies.
    async fn reopened_threads(&self, _slug: &str, _id: &str) -> Result<Vec<reviews::Reopened>> {
        Ok(Vec::new())
    }

    /// Opens review thread `thread` again, which [`Self::reopened_threads`] found resolved.
    async fn unresolve_thread(&self, _thread: &str) -> Result<()> {
        bail!("{} review threads can't be opened again", self.host_name())
    }

    /// Sets Proofkin's own `proofkin` status on commit `head` of repository `slug` to success,
    /// saying `description`.
    async fn clear_decline_status(&self, slug: &str, head: &str, description: &str) -> Result<()>;

    /// The base branch of pull request `number` of repository `slug`, which a merge queue batch
    /// is built on.
    async fn pull_base(&self, slug: &str, number: u64) -> Result<PullBase>;

    /// The commit branch `branch` of repository `slug` is at.
    async fn branch_head(&self, slug: &str, branch: &str) -> Result<String>;

    /// Why CI doesn't run on the merge queue's batch branches of repository `slug`
    /// (`proofkin/queue/**`), and what to add; `None` when it does.
    async fn batch_trigger_missing(&self, slug: &str) -> Result<Option<String>>;

    /// Builds batch branch `branch` of repository `slug`: from `base_head`, with each of
    /// `heads` (pull request numbers and heads, in order) merged in with a merge commit. A
    /// branch of that name left from before goes first. It asks `may_write` right before each
    /// write, and stops at the first one that refuses.
    async fn build_batch(
        &self,
        slug: &str,
        branch: &str,
        base_head: &str,
        heads: &[(u64, &str)],
        may_write: &MayWrite<'_>,
    ) -> Result<BatchBuild>;

    /// Starts CI on `head`, the head of batch branch `branch` of repository `slug`, built on
    /// base branch `base`: how it runs there, or why it can't.
    async fn start_batch_ci(
        &self,
        slug: &str,
        base: &str,
        branch: &str,
        head: &str,
    ) -> Result<BatchCi>;

    /// What CI, started as `ci` says, says about `head`, the head of batch branch `branch` of
    /// repository `slug`.
    async fn batch_checks(
        &self,
        slug: &str,
        branch: &str,
        head: &str,
        ci: &BatchCi,
    ) -> Result<ChecksVerdict>;

    /// Deletes batch branch `branch` of repository `slug`, if it is there.
    async fn delete_batch_branch(&self, slug: &str, branch: &str) -> Result<()>;
}

#[async_trait]
impl MergeHost for GithubCredentials {
    fn host_name(&self) -> &'static str {
        "GitHub"
    }

    fn account_words(&self) -> String {
        format!("GitHub account {}", self.user)
    }

    fn github(&self) -> Option<&GithubCredentials> {
        Some(self)
    }

    fn confirm_account(&self, profile: &crate::Profile, slug: &str) -> Result<()> {
        let now = crate::repo_account::github_account_for(profile, &self.host, slug)?;
        if now != Some((self.host.clone(), self.user.clone())) {
            bail!("the boss's GitHub account changed while it was checking the pull request");
        }
        Ok(())
    }

    async fn check_ready(
        &self,
        host: &str,
        slug: &str,
        branch: &str,
        ready: &ReadyPullRequest,
        wait: ChecksWait,
        strict: bool,
        stuck: Option<&ci::CheckLimits>,
        labeled: &LabeledChecks,
    ) -> Result<PlanMergeCheck> {
        self.check_plan_merge(host, slug, branch, ready, wait, strict, stuck, labeled)
            .await
    }

    async fn pull_state(
        &self,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<crate::github::PullState> {
        self.plan_pull_state(slug, ready).await
    }

    async fn pull_merge_commit(
        &self,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Option<String>> {
        let api = crate::tracker::GhApi::new(self.clone());
        merge_commit(&api, slug, ready.number).await
    }

    async fn merge(
        &self,
        slug: &str,
        id: &str,
        ready: &ReadyPullRequest,
        still_may: crate::github::StillMay<'_>,
        may: &MayMerge<'_>,
    ) -> Result<crate::github::MergeStart> {
        self.merge_plan_pull(slug, id, ready, still_may, may).await
    }

    async fn merge_queue_state(
        &self,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<crate::github::QueueState> {
        GithubCredentials::merge_queue_state(self, slug, ready).await
    }

    async fn dequeue(&self, slug: &str, id: &str, ready: &ReadyPullRequest) -> Result<()> {
        self.dequeue_plan_pull(slug, id, ready).await
    }

    async fn changed_paths(
        &self,
        host: &str,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Vec<String>> {
        self.plan_pull_paths(host, slug, ready).await
    }

    async fn changed_files(
        &self,
        host: &str,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Vec<ChangedFile>> {
        self.plan_pull_files(host, slug, ready).await
    }

    async fn comment(&self, id: &str, body: &str) -> Result<()> {
        self.comment_on_pull_request(id, body).await
    }

    async fn update_branch(
        &self,
        host: &str,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<BranchUpdate> {
        self.update_plan_pull_branch(host, slug, ready).await
    }

    async fn updated_head(
        &self,
        profile: &Profile,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Option<String>> {
        let Some(repo) = crate::repo_settings::linked(profile, &self.host, slug)? else {
            return Ok(None);
        };
        let api = crate::tracker::GhApi::new(self.clone());
        let updated = crate::github::updated_head(&api, slug, ready.number, &ready.head).await?;
        let Some(updated) = updated else {
            return Ok(None);
        };
        let only_base = self.only_merged_base(&repo, &ready.head, &updated).await?;
        Ok(only_base.then_some(updated.head))
    }

    async fn check_unattended(
        &self,
        host: &str,
        slug: &str,
        pull: &PullRef,
        branch: &str,
        signed: &str,
        seen: &mut UnattendedSeen,
    ) -> Result<UnattendedPull> {
        self.check_unattended_pull(host, slug, pull, branch, signed, seen)
            .await
    }

    async fn behind_base(&self, slug: &str, ready: &ReadyPullRequest) -> Result<Option<String>> {
        use crate::github::{Repeat, retry_transient};
        // A read whose answer couldn't be read is made again (#3351).
        let base =
            retry_transient(Repeat::Safe, || self.plan_pull_base(slug, ready.number)).await?;
        base.require(ready)?;
        let missing = retry_transient(Repeat::Safe, || {
            self.base_missing(slug, &base.branch, &ready.head)
        })
        .await?;
        Ok(missing.then_some(base.branch))
    }

    async fn review_pull(&self, slug: &str, number: u64, branch: &str) -> Result<ReviewPull> {
        self.check_review_pull(slug, number, branch).await
    }

    async fn decline_threads(&self, slug: &str, pull: &ReviewPull) -> Result<ReviewThreads> {
        reviews::read(slug, self, &pull.id, false).await
    }

    async fn may_resolve(&self, slug: &str) -> Result<()> {
        if !self.collaborator_can_write(slug, &self.user).await? {
            bail!("the boss's GitHub account doesn't have write access to the repository");
        }
        Ok(())
    }

    async fn pull_diff(&self, slug: &str, number: u64, _pull: &ReviewPull) -> Result<String> {
        self.pull_request_diff(slug, number).await
    }

    async fn answer_decline(&self, answer: &DeclineAnswer) -> Result<()> {
        reviews::reply_to_decline(&crate::tracker::GhApi::new(self.clone()), answer).await
    }

    async fn thread_comments(&self, thread: &str) -> Result<Vec<String>> {
        reviews::comment_ids(&crate::tracker::GhApi::new(self.clone()), thread).await
    }

    async fn reply_resolving(&self, thread: &str, body: &str) -> Result<String> {
        reviews::reply_resolving(&crate::tracker::GhApi::new(self.clone()), thread, body).await
    }

    async fn reply_as_owner(&self, thread: &str, body: &str) -> Result<()> {
        reviews::reply_as_owner(&crate::tracker::GhApi::new(self.clone()), thread, body).await
    }

    async fn resolve_thread(&self, thread: &str) -> Result<()> {
        reviews::resolve(&crate::tracker::GhApi::new(self.clone()), thread).await
    }

    async fn reopened_threads(&self, slug: &str, id: &str) -> Result<Vec<reviews::Reopened>> {
        reviews::reopened_threads(self, slug, id).await
    }

    async fn unresolve_thread(&self, thread: &str) -> Result<()> {
        reviews::unresolve(&crate::tracker::GhApi::new(self.clone()), thread).await
    }

    async fn clear_decline_status(&self, slug: &str, head: &str, description: &str) -> Result<()> {
        let api = crate::tracker::GhApi::new(self.clone());
        set_maintenance_status(&api, slug, head, CommitStatus::Success, description).await
    }

    async fn pull_base(&self, slug: &str, number: u64) -> Result<PullBase> {
        self.plan_pull_base(slug, number).await
    }

    async fn branch_head(&self, slug: &str, branch: &str) -> Result<String> {
        GithubCredentials::branch_head(self, slug, branch).await
    }

    async fn batch_trigger_missing(&self, slug: &str) -> Result<Option<String>> {
        GithubCredentials::batch_trigger_missing(self, slug).await
    }

    async fn build_batch(
        &self,
        slug: &str,
        branch: &str,
        base_head: &str,
        heads: &[(u64, &str)],
        may_write: &MayWrite<'_>,
    ) -> Result<BatchBuild> {
        GithubCredentials::build_batch(self, slug, branch, base_head, heads, may_write).await
    }

    /// The branch's push starts the workflows that run on pushes to batch branches.
    async fn start_batch_ci(
        &self,
        _slug: &str,
        _base: &str,
        _branch: &str,
        _head: &str,
    ) -> Result<BatchCi> {
        Ok(BatchCi::Pushed)
    }

    async fn batch_checks(
        &self,
        slug: &str,
        _branch: &str,
        head: &str,
        _ci: &BatchCi,
    ) -> Result<ChecksVerdict> {
        self.commit_checks(slug, head).await
    }

    async fn delete_batch_branch(&self, slug: &str, branch: &str) -> Result<()> {
        GithubCredentials::delete_batch_branch(self, slug, branch).await
    }
}

/// How GitHub pull request `pr` in `state` stands, as [`GithubCredentials::pull_request_state`]
/// read it (`whole`: without an error), with the `jobs` of its head's check runs once one was
/// cancelled.
pub(crate) fn github_status(
    pr: &serde_json::Value,
    state: &str,
    jobs: Option<&HeadJobs>,
    whole: bool,
) -> Status {
    let head = (|| {
        if pr["isCrossRepository"].as_bool() != Some(false) {
            return None;
        }
        Some(PullHead {
            id: pr["id"].as_str()?.to_owned(),
            branch: pr["headRefName"].as_str()?.to_owned(),
            commit: pr["headRefOid"].as_str()?.to_owned(),
        })
    })();
    let conflict = (|| {
        let head = head.as_ref()?;
        if pr["mergeable"].as_str() != Some("CONFLICTING") {
            return None;
        }
        Some(Conflict {
            id: head.id.clone(),
            base: pr["baseRefName"].as_str()?.to_owned(),
            base_commit: pr["baseRefOid"].as_str()?.to_owned(),
            branch: head.branch.clone(),
            head_commit: head.commit.clone(),
        })
    })();
    let draft = pr["isDraft"].as_bool();
    let merge_state = draft.and(pr["mergeStateStatus"].as_str());
    // GitHub normally reports DRAFT, not CLEAN, while the draft flag is set.
    // It can report the actual merge state only after the draft is promoted.
    let commit = &pr["commits"]["nodes"][0]["commit"];
    let checks = &commit["statusCheckRollup"];
    let head_commit = pr["headRefOid"].as_str().unwrap_or_default();
    let mut status = Status {
        state: state.to_owned(),
        conflict,
        head,
        head_author: commit["author"]["user"]["login"]
            .as_str()
            .or_else(|| commit["committer"]["user"]["login"].as_str())
            .or_else(|| commit["author"]["name"].as_str())
            .filter(|_| commit["oid"].as_str() == Some(head_commit))
            .map(crate::runs::one_line),
        base: pr["baseRefName"].as_str().map(str::to_owned),
        base_commit: pr["baseRef"]["target"]["oid"].as_str().map(str::to_owned),
        merge_state: merge_state.map(str::to_owned),
        is_draft: draft == Some(true),
        ci_started: ci_started(pr),
        description: pr["body"].as_str().map(|text| body::Current {
            host: body::Host::Github,
            text: text.to_owned(),
        }),
        ..Default::default()
    };
    status.read_checks(checks, jobs, head_commit);
    status.head_checks = head_checks(checks);
    status.draft_mergeable = merge_state == Some("DRAFT")
        && pr["mergeable"].as_str() == Some("MERGEABLE")
        && !status.checks_pending_or_failed
        && whole;
    status
}

/// Where the boss merges the pull requests of repository `slug` on `host`, picked by the host:
/// on GitHub with the account `profile`'s owner connected the repository to, else with
/// `profile`'s GitHub account, or on Azure Repos with the account its owner connected the
/// repository to.
pub(crate) async fn merge_host(
    profile: &crate::Profile,
    host: &str,
    slug: &str,
) -> Result<Box<dyn MergeHost>> {
    merge_host_with(profile, host, slug, &Cli::gh()).await
}

/// [`merge_host`], asking `gh` for a GitHub account's token.
async fn merge_host_with(
    profile: &crate::Profile,
    host: &str,
    slug: &str,
    gh: &Cli,
) -> Result<Box<dyn MergeHost>> {
    Ok(match RepoHost::of_host(host) {
        RepoHost::AzureRepos => Box::new(AzureRepos::for_boss(profile, host, slug).await?),
        RepoHost::Github => {
            Box::new(crate::repo_account::github_for(profile, host, slug, gh).await?)
        }
    })
}

pub(crate) async fn set_maintenance_status(
    api: &crate::tracker::GhApi,
    slug: &str,
    commit: &str,
    state: CommitStatus,
    description: &str,
) -> Result<()> {
    let description: String = crate::redact::redact(description)
        .0
        .replace(char::is_control, " ")
        .chars()
        .take(140)
        .collect();
    api.post(
        &format!("repos/{slug}/statuses/{commit}"),
        json!({ "state": state, "context": STATUS_CONTEXT, "description": description }),
    )
    .await
}

/// The newest pull request from `ask.branch` whose head is `ask.commit`, if there is one:
/// an earlier try of the step opened it.
async fn opened_from(api: &dyn Api, repo: &Repo, ask: &PullRequestAsk) -> Result<Option<Opened>> {
    let (owner, name) = repo
        .slug
        .split_once('/')
        .with_context(|| format!("{} isn't owner/name", repo.slug))?;
    let reply = api
        .graphql(
            "query OpenedFrom($owner: String!, $name: String!, $branch: String!) { repository(owner: $owner, name: $name) { pullRequests(headRefName: $branch, first: 10, orderBy: {field: CREATED_AT, direction: DESC}) { nodes { number state url headRefOid } } } }",
            json!({ "owner": owner, "name": name, "branch": ask.branch }),
        )
        .await?;
    let Some(nodes) = reply.data["repository"]["pullRequests"]["nodes"].as_array() else {
        bail!(
            "{}",
            reply
                .errors
                .first()
                .map(|e| e.message.clone())
                .unwrap_or_else(|| format!("GitHub has no repository {}", repo.slug))
        );
    };
    Ok(nodes
        .iter()
        .find(|pr| pr["headRefOid"].as_str() == Some(ask.commit.as_str()))
        .and_then(|pr| {
            Some(Opened {
                number: pr["number"].as_u64()?,
                url: pr["url"].as_str()?.to_owned(),
                state: pr["state"].as_str()?.to_owned(),
                existed: true,
                proof: false,
                description_note: None,
            })
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #2979: the step card's button for another round reads the words the step's
    /// statuses name it by.
    #[test]
    fn the_cards_round_button_reads_the_words_the_statuses_name() {
        let card = include_str!("../ui/app/25-first-steps.js");
        let label = format!("round ? (busy ? \"Asking…\" : \"{TRY_ANOTHER_ROUND}\")");
        assert!(
            card.contains(&label),
            "the card's round button isn't {TRY_ANOTHER_ROUND}"
        );
    }

    #[test]
    fn only_task_branches_are_asked_for() {
        for ok in ["p2p/boss/12-1795411590", "p2p/a.b/c_d/9"] {
            assert!(task_branch_ok(ok), "{ok}");
        }
        for bad in [
            "main",
            "p2p/",
            "p2p/../main",
            "p2p/boss/../../x",
            "p2p/boss/-x",
            "p2p/boss/.hidden",
            "p2p/boss/x.lock",
            "p2p/boss x",
            "p2p//x",
            "p2p/boss/x;rm",
        ] {
            assert!(!task_branch_ok(bad), "{bad}");
        }
    }

    #[test]
    fn reviewers_are_asked_once_each_and_the_output_says_who_was_not() {
        let ask = PullRequestAsk {
            branch: "p2p/boss/1".into(),
            commit: "c".into(),
            title: "t".into(),
            signoffs: Vec::new(),
            update_off: false,
            comments_off: false,
            ci_off: false,
            ci_cancel_off: false,
            draft: false,
            labels: Vec::new(),
            retry_profile: None,
            takeover: None,
            boss_merges: false,
            people: approvals::PeopleAsk::Now,
            requester_github: None,
            copilot_review: false,
            work_item: None,
            supersedes: Vec::new(),
            lessons: None,
            description: None,
            reviewers: ["carol", "Carol", "bad login", "-x", "dave"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        };
        let (ok, not) = reviewers_to_ask(&ask);
        assert_eq!(ok, ["carol", "dave"]);
        assert_eq!(
            not,
            [
                Review::not_asked("bad login", "not a GitHub login or an Azure DevOps user"),
                Review::not_asked("-x", "not a GitHub login or an Azure DevOps user")
            ]
        );
        let many = PullRequestAsk {
            reviewers: (0..12).map(|n| format!("r{n}")).collect(),
            ..ask
        };
        let (ok, not) = reviewers_to_ask(&many);
        assert_eq!((ok.len(), not.len()), (10, 2));
        assert_eq!(not[0], Review::not_asked("r10", "more than 10 reviewers"));

        assert_eq!(
            reviews_text(&[
                Review::asked("carol"),
                Review::not_asked("erin", "not a collaborator of acme/app"),
                Review::asked("dave"),
                Review::not_asked("boss", "the pull request's author"),
            ]),
            " Asked to review: carol, dave. Not asked to review: erin (not a collaborator of acme/app); boss (the pull request's author)."
        );
        assert_eq!(reviews_text(&[]), "");
    }

    /// Issue #1894: a pull request step asks Azure DevOps users, by email, beside GitHub
    /// logins: each once, case aside, required when it is named so once (`!` after the email),
    /// and its output says which are required. Only an email takes the `!`.
    #[test]
    fn azure_devops_users_are_asked_once_each_and_required_when_named_so() {
        let ask: PullRequestAsk = serde_json::from_value(json!({
            "branch": "p2p/boss/1", "commit": "c", "title": "t",
            "reviewers": [
                "ada@example.com", "octocat", "bo@example.com", "BO@example.com!",
                "Ada@example.com", "octocat!", "ada@localhost",
            ],
        }))
        .unwrap();
        let (ok, not) = reviewers_to_ask(&ask);
        assert_eq!(ok, ["ada@example.com", "octocat", "BO@example.com!"]);
        let why = "not a GitHub login or an Azure DevOps user";
        assert_eq!(
            not,
            [
                Review::not_asked("octocat!", why),
                Review::not_asked("ada@localhost", why)
            ]
        );
        assert_eq!(
            azure_reviewer("BO@example.com!"),
            Some(("BO@example.com", true))
        );
        assert_eq!(
            azure_reviewer("ada@example.com"),
            Some(("ada@example.com", false))
        );
        assert_eq!(azure_reviewer("octocat"), None);
        assert_eq!(reviewer_name("BO@example.com!"), "BO@example.com");
        assert_eq!(
            reviews_text(&[
                Review::asked("ada@example.com"),
                Review::asked_required("bo@example.com"),
                Review::asked_optional_only("guest@partner.example", "not listed"),
            ]),
            " Asked to review: ada@example.com, bo@example.com (required), \
             guest@partner.example (optional only, not made required: not listed)."
        );
    }

    /// Issue #1646: a pull request step adds each label it is asked for once, case aside (as
    /// GitHub tells labels apart), up to the most a step adds, and its output says which it
    /// added and which it didn't, and why. An ask from an older boss has none.
    #[test]
    fn labels_are_added_once_each_and_the_output_says_which_were_not() {
        let ask = |labels: Vec<String>| -> PullRequestAsk {
            serde_json::from_value(json!({
                "branch": "p2p/boss/1", "commit": "c", "title": "t", "labels": labels,
            }))
            .unwrap()
        };
        let older: PullRequestAsk =
            serde_json::from_value(json!({ "branch": "p2p/boss/1", "commit": "c", "title": "t" }))
                .unwrap();
        assert!(older.labels.is_empty());
        let named = ["windows", "Windows", "a,b", "ci: slow"].map(String::from);
        let (ok, not) = labels_to_add(&ask(named.to_vec()));
        assert_eq!(ok, ["windows", "ci: slow"]);
        assert_eq!(not, [("a,b".to_owned(), "not a label's name".to_owned())]);
        let (ok, not) = labels_to_add(&ask((0..12).map(|n| format!("l{n}")).collect()));
        assert_eq!((ok.len(), not.len()), (10, 2));
        assert_eq!(not[0], ("l10".to_owned(), "more than 10 labels".to_owned()));
        assert_eq!(
            labels_text(&ok[..2], &not[..1]),
            " Labeled: l0, l1. Not labeled: l10 (more than 10 labels)."
        );
        assert_eq!(labels_text(&[], &[]), "");
    }

    #[test]
    fn a_description_closes_the_issues_and_names_who_asked() {
        let step = |by: &str| Asked {
            by: by.into(),
            step: Some("ship".into()),
            ..Default::default()
        };
        let body = description(
            &["acme/app#3".into(), "other/lib#9".into(), "bad".into()],
            "acme/app",
            &step("bo*ss_`x`"),
            &[],
        );
        assert_eq!(
            body,
            "Closes #3\nCloses other/lib#9\n\nOpened by Proofkin for **bossx**, as a pull request step of their plan.\n"
        );
        assert_eq!(
            description(&[], "acme/app", &step("boss"), &[]),
            "Opened by Proofkin for **boss**, as a pull request step of their plan.\n"
        );
        // Asked for from a finished run's card, and approved by the clone's owner.
        let from_run = Asked {
            by: "boss".into(),
            run: Some("20261123-064022-169d7".into()),
            plan: None,
            step: None,
            approval: Some(OwnerApproval {
                by: "alice".into(),
                note: "fine, @team see `x`".into(),
            }),
            ..Default::default()
        };
        assert_eq!(
            description(&[], "acme/app", &from_run, &[]),
            "Opened by Proofkin for **boss**, who asked for it from their evidence run `20261123-064022-169d7`.\n\n**alice** approved opening it with their GitHub account, noting `fine, @team see 'x'`.\n"
        );
        assert_eq!(number_of("https://github.com/acme/app/pull/12"), Some(12));
        assert_eq!(number_of("https://github.com/acme/app/pull/12/"), Some(12));
        assert_eq!(number_of("https://github.com/acme/app/issues/12"), None);
    }

    /// #2529: a plan's pull request names the pull requests it supersedes, by number in its
    /// own repository and in full elsewhere, once each, after the issues it closes.
    #[test]
    fn a_description_names_the_pull_requests_its_plan_supersedes() {
        let asked = |supersedes: &[&str]| Asked {
            by: "boss".into(),
            step: Some("ship".into()),
            supersedes: supersedes.iter().map(|pull| (*pull).to_owned()).collect(),
            ..Default::default()
        };
        let pulls = [
            "#2502",
            "Acme/App#7",
            "other/lib#9",
            "#2502",
            "#0",
            "bad#x",
            "a b/c#4",
        ];
        assert_eq!(
            description(&["acme/app#3".into()], "acme/app", &asked(&pulls), &[]),
            "Closes #3\nSupersedes #2502, #7, other/lib#9.\n\nOpened by Proofkin for **boss**, as a pull request step of their plan.\n"
        );
        assert_eq!(
            description(&[], "acme/app", &asked(&["#5"]), &[]),
            "Supersedes #5.\n\nOpened by Proofkin for **boss**, as a pull request step of their plan.\n"
        );
        assert_eq!(
            description(&[], "acme/app", &asked(&[]), &[]),
            "Opened by Proofkin for **boss**, as a pull request step of their plan.\n"
        );
    }

    /// #1890: the name a requester's owner gave themselves is the peer's word, so a pull
    /// request's description shows it only as code beside the requester's allowlist name: a
    /// backtick in it can't end the code span and let GitHub read its mention, link or issue.
    #[test]
    fn a_requesters_display_name_stays_in_its_code_span_beside_its_allowlist_name() {
        let named = |name: &str| Asked {
            by: "boss".into(),
            display_name: Some(name.into()),
            step: Some("ship".into()),
            ..Default::default()
        };
        assert_eq!(
            description(
                &[],
                "acme/app",
                &named("Bob` @acme/security <a href=https://x.test>x</a> `#12"),
                &[]
            ),
            "Opened by Proofkin for **boss** (`Bob' @acme/security <a href=https://x.test>x</a> \
             '#12`), as a pull request step of their plan.\n"
        );
        // Its allowlist name again isn't said twice.
        assert_eq!(
            description(&[], "acme/app", &named("boss"), &[]),
            "Opened by Proofkin for **boss**, as a pull request step of their plan.\n"
        );
    }

    /// A pull request a plan's step opens names the plan's ID and its run (#1030), as one
    /// asked for from a finished run's card does.
    #[test]
    fn a_pull_requests_description_names_its_plan_id_and_run() {
        let asked = Asked {
            by: "boss".into(),
            run: Some("20261205-235915-688d4".into()),
            plan: Some(136),
            step: Some("ship".into()),
            approval: None,
            ..Default::default()
        };
        assert_eq!(
            description(&["acme/app#3".into()], "acme/app", &asked, &[]),
            "Closes #3\n\nOpened by Proofkin for **boss**, as a pull request step of their plan \
             136 (run `20261205-235915-688d4`).\n"
        );
        let from_card = Asked {
            step: None,
            ..asked
        };
        assert_eq!(
            description(&[], "acme/app", &from_card, &[]),
            "Opened by Proofkin for **boss**, who asked for it from their plan 136 (evidence run \
             `20261205-235915-688d4`).\n"
        );
    }

    /// #1208: a pull request's description names who asked for it with the GitHub account
    /// they proved (#1204), as a link that notifies no one, its plan's run, and the agent,
    /// release, AI agent and model that did the work; the work's proof follows it (see
    /// [`ProfilePulls::open`]).
    #[test]
    fn a_pull_requests_description_names_who_asked_their_github_account_and_who_did_the_work() {
        let asked = Asked {
            by: "boss".into(),
            run: Some("20261205-235915-688d4".into()),
            plan: Some(136),
            step: Some("ship".into()),
            github: Some(crate::trust::ProvenGithub {
                login: "boss-gh".into(),
                host: "GitHub.com".into(),
            }),
            done_by: Some(DoneBy {
                agent: "work*er".into(),
                release: Some("fixer `2`".into()),
                provider: Some(crate::llm::Provider::Copilot),
                model: Some("gpt-5.1\n".into()),
            }),
            ..Default::default()
        };
        assert_eq!(
            description(&[], "acme/app", &asked, &[]),
            "Opened by Proofkin for **boss**, as a pull request step of their plan 136 (run \
             `20261205-235915-688d4`).\n**boss** proved they sign in to GitHub as \
             [boss-gh](https://github.com/boss-gh).\nDone by **worker** as agent `fixer '2'` \
             with Copilot, model `gpt-5.1`.\n"
        );
        // Without a proven account, a release or a known model, it says what it knows.
        let plain = Asked {
            github: None,
            done_by: Some(DoneBy {
                agent: "worker".into(),
                provider: Some(crate::llm::Provider::Claude),
                ..Default::default()
            }),
            ..asked.clone()
        };
        assert!(
            description(&[], "acme/app", &plain, &[])
                .ends_with("(run `20261205-235915-688d4`).\nDone by **worker** with Claude.\n")
        );
        // An account that isn't a GitHub login isn't linked.
        let odd = Asked {
            github: Some(crate::trust::ProvenGithub {
                login: "x](https://evil.example".into(),
                host: "github.com".into(),
            }),
            ..plain
        };
        assert!(!description(&[], "acme/app", &odd, &[]).contains("proved"));

        // Who did it, from the signed record: the route it fell back to, unless the commit
        // names the model.
        let mut signed = Evidence::new(
            EvidenceKind::Task,
            "worker",
            iroh::SecretKey::generate().public(),
            iroh::SecretKey::generate().public(),
            7,
        );
        signed.provider = Some(crate::llm::Provider::Copilot);
        signed.fallback = Some(crate::factory::routing::Fallback {
            from: crate::factory::routing::Route {
                provider: crate::llm::Provider::Copilot,
                model: Some("gpt-5".into()),
                effort: None,
            },
            to: crate::factory::routing::Route {
                provider: crate::llm::Provider::Claude,
                model: Some("sonnet".into()),
                effort: None,
            },
            error: "refused".into(),
        });
        let done = DoneBy::of(&signed, None);
        assert_eq!(
            (done.agent.as_str(), done.provider, done.model.as_deref()),
            ("worker", Some(crate::llm::Provider::Claude), Some("sonnet"))
        );
        let named = DoneBy::of(&signed, Some("opus".into()));
        assert_eq!(named.model.as_deref(), Some("opus"));
    }

    #[test]
    fn the_sign_offs_that_check_out_go_on_the_pull_request() {
        let (carol, boss) = (iroh::SecretKey::generate(), iroh::SecretKey::generate());
        let answer = |approved: bool, output: &str| {
            let mut e = Evidence::new(
                EvidenceKind::Approval,
                "carol",
                carol.public(),
                boss.public(),
                7,
            );
            e.approved = Some(approved);
            e.finished_unix = 1_795_411_590;
            SignOff {
                step: "ok".into(),
                output: output.into(),
                evidence: e.sign(output, &carol),
            }
        };
        let good = answer(true, "Approved by carol: Ship it, @team see #12 `now`");
        let asker = boss.public().to_string();
        assert!(good.checks_out(&asker));
        // Asked for by another peer, rejected, or with other words than it signed: left out.
        assert!(!good.checks_out(&carol.public().to_string()));
        assert!(!answer(false, "Rejected by carol: not yet").checks_out(&asker));
        let forged = SignOff {
            output: "Approved by carol: anything".into(),
            ..good.clone()
        };
        assert!(!forged.checks_out(&asker));

        let body = description(
            &[],
            "acme/app",
            &Asked {
                by: "boss".into(),
                run: Some("20261123-064022-169d7".into()),
                plan: None,
                step: Some("ship".into()),
                approval: None,
                ..Default::default()
            },
            &[good],
        );
        assert!(
            body.contains("\n### Sign-offs\n\n- `ok`: approved by **carol** (key `"),
            "{body}"
        );
        // Its words are code: they mention no one and link nothing.
        assert!(
            body.contains(" on 2026-11-23 05:26:30 UTC, noting `Ship it, @team see #12 'now'`\n"),
            "{body}"
        );
        assert!(
            body.contains("they are in boss's evidence run `20261123-064022-169d7`, which `proofkin runs verify` checks again"),
            "{body}"
        );
    }

    #[test]
    fn a_clean_head_is_ready_to_merge_only_once_its_ci_started() {
        let clean = |ci_started: bool| Status {
            state: "OPEN".into(),
            merge_state: Some("CLEAN".into()),
            ci_started,
            ..Default::default()
        };
        // GitHub calls a head without checks clean when nothing requires them.
        assert_eq!(clean(false).merge_wait().as_deref(), Some(CHECKS_TO_START));
        assert_eq!(clean(true).merge_wait(), None);
        // A clean draft is still marked ready for review first.
        let draft = Status {
            is_draft: true,
            ..clean(false)
        };
        assert_eq!(
            draft.merge_wait().as_deref(),
            Some("the draft to be marked ready for review")
        );
    }

    /// What a pull request step's card says of its CI (#1399), from GitHub's rollup of the
    /// head's checks: a failed check wins over one still running, and the step's own status
    /// alone isn't CI.
    #[test]
    fn a_heads_ci_is_failing_pending_passing_or_not_started() {
        use crate::protocol::Ci;
        let head = |ci_started, checks_pending_or_failed, checks_failed| Status {
            state: "OPEN".into(),
            ci_started,
            checks_pending_or_failed,
            checks_failed,
            ..Default::default()
        };
        assert_eq!(head(false, false, false).ci(), Ci::NotStarted);
        assert_eq!(head(true, true, false).ci(), Ci::Pending);
        assert_eq!(head(true, true, true).ci(), Ci::Failing);
        assert_eq!(head(true, false, false).ci(), Ci::Passing);
        // Only the step's own `proofkin` status failing keeps it from GitHub's CLEAN.
        let own_failing = Status {
            merge_state: Some("UNSTABLE".into()),
            own_status: Some("FAILURE".into()),
            ..head(true, false, false)
        };
        assert_eq!(own_failing.ci(), Ci::Passing);
    }

    /// Issue #1623: the step's card and the boss's wait read a head's rollup by the rule for
    /// check runs: one in progress, with its conclusion and when it completed, has finished,
    /// though GitHub's rollup state reads it by its status as pending.
    #[test]
    fn a_rollup_reads_a_check_run_with_a_conclusion_and_completed_at_as_finished() {
        let rollup = |nodes: serde_json::Value| {
            json!({
                "state": "PENDING",
                "contexts": {"pageInfo": {"hasNextPage": false}, "nodes": nodes},
            })
        };
        let done = |conclusion: &str| {
            json!({
                "name": "changes", "status": "IN_PROGRESS", "conclusion": conclusion,
                "completedAt": "2026-12-08T21:43:28Z",
            })
        };
        let state = |nodes| rollup_state(&rollup(nodes));
        assert_eq!(state(json!([done("SUCCESS")])).as_deref(), Some("SUCCESS"));
        assert_eq!(state(json!([done("FAILURE")])).as_deref(), Some("FAILURE"));
        // Another check that hasn't finished, or the step's own pending status, keeps it
        // pending; a failed one wins over them, as it does in GitHub's own state, the card's
        // reading with the step's own status listed, and the merge's.
        let running = json!({"name": "test", "status": "IN_PROGRESS", "conclusion": null});
        let own = json!({"context": "proofkin", "state": "PENDING"});
        for other in [running, own] {
            let nodes = json!([done("SUCCESS"), other.clone()]);
            assert_eq!(state(nodes).as_deref(), Some("PENDING"));
            let nodes = json!([done("FAILURE"), other]);
            assert_eq!(state(nodes).as_deref(), Some("FAILURE"));
        }
        // With the step's own status listed, the card reads CI's checks apart from it.
        let own = json!({"context": "proofkin", "state": "FAILURE"});
        let read = ci_rollup(&rollup(json!([done("SUCCESS"), own])), None)
            .map(|read| (read.pending || read.failed, read.failed, read.own));
        assert_eq!(read, Some((false, false, Some("FAILURE".to_owned()))));
        // GitHub's state stands when no check run reads otherwise, or not every check is listed.
        let completed = json!({"name": "changes", "status": "COMPLETED", "conclusion": "SUCCESS"});
        assert_eq!(state(json!([completed])).as_deref(), Some("PENDING"));
        let mut partial = rollup(json!([done("SUCCESS")]));
        partial["contexts"]["pageInfo"]["hasNextPage"] = json!(true);
        assert_eq!(rollup_state(&partial).as_deref(), Some("PENDING"));
    }

    /// A head of acme/app whose check runs the tests of #1717 read.
    const HEAD: &str = "d38eed2f0c1b2a3948576a6b5c4d3e2f1a0b9c8d";

    /// The jobs of acme/app's check runs (see [`crate::github::jobs::tests`]).
    fn acme_jobs() -> HeadJobs {
        use crate::github::jobs::{tests, workflow_calls};
        let calls = workflow_calls(&tests::workflows());
        HeadJobs::new(&tests::runs(), calls, "github.com", "acme/app")
    }

    /// A rollup that lists `nodes` and the step's own passing `proofkin` status, each check,
    /// as GitHub's state counts a cancelled check run failed.
    fn listed(nodes: &[serde_json::Value]) -> serde_json::Value {
        let mut nodes = nodes.to_vec();
        nodes.push(json!({"context": "proofkin", "state": "SUCCESS"}));
        json!({"state": "FAILURE", "contexts": {"pageInfo": {"hasNextPage": false}, "nodes": nodes}})
    }

    /// What a pull request step reads of [`HEAD`], whose rollup lists `nodes`, while GitHub
    /// calls it `merge_state`.
    fn polled(merge_state: &str, nodes: &[serde_json::Value]) -> Status {
        let mut status = Status {
            state: "OPEN".into(),
            merge_state: Some(merge_state.into()),
            ci_started: true,
            ..Default::default()
        };
        status.read_checks(&listed(nodes), Some(&acme_jobs()), HEAD);
        status
    }

    /// Issue #1717: a cancelled check run that another run of its job on the head replaced
    /// counts for nothing. On #1715, ci.yml's call of windows.yml (`windows / test-windows`)
    /// was cancelled, and windows.yml's own run (`test-windows`) ran. While that run runs, CI
    /// is pending. Once it passed, CI passed: the head GitHub calls UNSTABLE for the cancelled
    /// run waits for nothing, and the boss takes it for clean. Once it failed, it is a failed
    /// check, for a CI-fix round.
    #[test]
    fn a_cancelled_check_run_another_run_of_its_job_replaced_counts_for_nothing() {
        use crate::github::jobs::tests::check;
        use crate::protocol::Ci;
        let test = check("test", 1, Some("SUCCESS"));
        let cancelled = check("windows / test-windows", 1, Some("CANCELLED"));
        let windows = |conclusion| check("test-windows", 3, conclusion);
        let duplicate = [test.clone(), cancelled.clone(), windows(Some("SUCCESS"))];
        let passed = polled("UNSTABLE", &duplicate);
        assert!(passed.checks_replaced && !passed.checks_pending_or_failed);
        assert!(!passed.checks_failed && passed.checks_cancelled.is_none());
        assert_eq!(passed.merge_wait(), None);
        assert_eq!(passed.ci(), Ci::Passing);
        assert!(passed_with_replaced(&listed(&duplicate), &acme_jobs()));
        // Without the jobs of its check runs, the cancelled one is no other run's.
        let mut unread = Status::default();
        unread.read_checks(&listed(&duplicate), None, HEAD);
        assert!(unread.checks_cancelled.is_some() && !unread.checks_replaced);

        let running = [test.clone(), cancelled.clone(), windows(None)];
        let pending = polled("UNSTABLE", &running);
        assert!(pending.checks_pending_or_failed && !pending.checks_failed);
        assert!(pending.checks_cancelled.is_none());
        assert_eq!(pending.merge_wait().as_deref(), Some(CHECKS_TO_PASS_WAIT));
        assert_eq!(pending.ci(), Ci::Pending);
        assert!(!passed_with_replaced(&listed(&running), &acme_jobs()));

        let failed = polled("UNSTABLE", &[test, cancelled, windows(Some("FAILURE"))]);
        assert!(failed.checks_failed && failed.checks_cancelled.is_none());
        assert_eq!(failed.merge_wait().as_deref(), Some(CHECKS_FAILED_WAIT));
        assert_eq!(failed.ci(), Ci::Failing);
    }

    /// Issue #1717: a cancelled check run that no other run of its job on the head replaced
    /// neither passed nor failed. It gets no CI-fix round, and holds the merge, whether GitHub
    /// calls the head UNSTABLE, BLOCKED or CLEAN: the step's card names the check and the
    /// head, and says no other run replaced it. A passing job of another workflow with the
    /// same name, or a skipped run of its own, doesn't replace it, and a failed check comes
    /// first. The boss never takes the head for passed, for a required check as for any.
    #[test]
    fn a_cancelled_check_run_no_other_run_replaced_holds_the_merge_and_the_card_names_it() {
        use crate::github::jobs::tests::check;
        use crate::protocol::Ci;
        let test = check("test", 1, Some("SUCCESS"));
        let cancelled = check("windows / test-windows", 1, Some("CANCELLED"));
        // docs.yml's own `test-windows`, and windows.yml's, skipped as for another label.
        let docs = check("test-windows", 4, Some("SUCCESS"));
        let skipped = check("test-windows", 3, Some("SKIPPED"));
        let alone = [test.clone(), cancelled.clone(), docs, skipped];
        let wait = "`windows / test-windows` to run again: it was cancelled on `d38eed2` and no \
                    other run replaced it";
        for state in ["UNSTABLE", "BLOCKED", "CLEAN"] {
            let status = polled(state, &alone);
            assert!(
                !status.checks_failed && status.checks_pending_or_failed,
                "{state}"
            );
            assert!(!status.checks_replaced, "{state}");
            assert_eq!(status.merge_wait().as_deref(), Some(wait), "{state}");
            assert_eq!(status.ci(), Ci::Pending, "{state}");
        }
        assert!(!passed_with_replaced(&listed(&alone), &acme_jobs()));
        let failed = polled("UNSTABLE", &[check("lint", 1, Some("FAILURE")), cancelled]);
        assert_eq!(failed.merge_wait().as_deref(), Some(CHECKS_FAILED_WAIT));

        let verdict = |list: &[(&str, bool, &str)]| {
            let checks: Vec<PullRequestCheck> = list
                .iter()
                .map(|&(name, required, result)| PullRequestCheck {
                    name: name.into(),
                    required,
                    result: result.into(),
                    millis: None,
                })
                .collect();
            checks_verdict(&checks)
        };
        let required = [
            ("test", true, "SUCCESS"),
            ("test-windows", true, "CANCELLED"),
        ];
        let cancelled = ChecksVerdict::Cancelled("test-windows".into());
        assert_eq!(verdict(&required), cancelled);
        let any = [
            ("test", false, "IN_PROGRESS"),
            ("test-windows", false, "CANCELLED"),
        ];
        assert_eq!(verdict(&any), cancelled);
        let failed = [
            ("lint", true, "FAILURE"),
            ("test-windows", true, "CANCELLED"),
        ];
        assert_eq!(verdict(&failed), ChecksVerdict::Failed("lint".into()));
    }

    /// Issue #1717: a cancelled check run names the job it runs, which its step re-runs once per
    /// head (see [`reruns::CancelledReruns`]): ci.yml's `windows / test-windows` and
    /// windows.yml's own `test-windows` run windows.yml's `test-windows` job, and docs.yml's
    /// `test-windows` another. Once GitHub said which workflow runs are on the head, a cancelled
    /// check run of GitHub Actions that isn't a job of the repository's workflows, as one an
    /// action made, is none the step can re-run: it waits for a person, without Retry, not for
    /// GitHub. Before then, it waits for GitHub to say.
    #[test]
    fn a_cancelled_check_run_names_its_job_and_one_that_isnt_a_job_waits_for_a_person() {
        use crate::github::jobs::tests::check;
        use reruns::{CancelledReruns, NeedsPerson, Next};
        let job_of = |name: &str, run: u64| {
            let cancelled = check(name, run, Some("CANCELLED"));
            let status = polled("UNSTABLE", &[check("test", 1, Some("SUCCESS")), cancelled]);
            status
                .checks_cancelled
                .and_then(|cancelled| cancelled.workflow_job)
        };
        let job = |workflow: &str| Job {
            workflow: format!(".github/workflows/{workflow}"),
            name: "test-windows".to_owned(),
        };
        let windows = Some(job("windows.yml"));
        assert_eq!(job_of("windows / test-windows", 1), windows);
        assert_eq!(job_of("test-windows", 3), windows);
        assert_eq!(job_of("test-windows", 4), Some(job("docs.yml")));

        let mut made = check("deploy preview", 1, Some("CANCELLED"));
        made["detailsUrl"] = json!("https://github.com/acme/app/runs/77");
        let status = polled("UNSTABLE", std::slice::from_ref(&made));
        let cancelled = status.cancelled_wait().expect("it holds the merge");
        assert!(!cancelled.actions && cancelled.job.is_none());
        let reruns = CancelledReruns::default();
        let person = Next::Person(NeedsPerson::NotActions);
        assert_eq!(reruns.next(cancelled, true, true), person);
        let mut unread = Status::default();
        unread.read_checks(&listed(&[made]), None, HEAD);
        let cancelled = unread.checks_cancelled.expect("a cancelled check run");
        assert!(cancelled.actions);
        assert_eq!(reruns.next(&cancelled, true, true), Next::Wait);
    }

    #[test]
    fn green_means_ci_ran_and_the_checks_that_count_passed() {
        use ChecksVerdict::{Failed, NotStarted, Passed, Pending};
        fn checks(list: &[(&str, bool, &str)]) -> Vec<PullRequestCheck> {
            list.iter()
                .map(|&(name, required, result)| PullRequestCheck {
                    name: name.into(),
                    required,
                    result: result.into(),
                    millis: None,
                })
                .collect()
        }
        let verdict = |list: &[(&str, bool, &str)]| checks_verdict(&checks(list));
        // No checks, or only Proofkin's own status, means CI hasn't started.
        assert_eq!(verdict(&[]), NotStarted);
        for result in ["SUCCESS", "PENDING"] {
            assert_eq!(verdict(&[("proofkin", false, result)]), NotStarted);
            assert_eq!(verdict(&[("Proofkin", true, result)]), NotStarted);
        }
        assert_eq!(verdict(&[("test", false, "QUEUED")]), Pending);
        assert_eq!(verdict(&[("test", false, "IN_PROGRESS")]), Pending);
        let passed = [("test", false, "SUCCESS"), ("proofkin", false, "SUCCESS")];
        assert_eq!(verdict(&passed), Passed);
        let passed = [("test", false, "NEUTRAL"), ("docs", false, "SKIPPED")];
        assert_eq!(verdict(&passed), Passed);
        // Without required checks, every check counts.
        let failed = [("test", false, "SUCCESS"), ("lint", false, "FAILURE")];
        assert_eq!(verdict(&failed), Failed("lint".into()));
        let failed = [("test", false, "TIMED_OUT")];
        assert_eq!(verdict(&failed), Failed("test".into()));
        // A failure counts even while other checks run.
        let failed = [("test", false, "IN_PROGRESS"), ("lint", false, "ERROR")];
        assert_eq!(verdict(&failed), Failed("lint".into()));
        // Required checks decide when there are any.
        let required = [("test", true, "SUCCESS"), ("lint", false, "FAILURE")];
        assert_eq!(verdict(&required), Passed);
        let required = [("test", true, "EXPECTED"), ("lint", false, "SUCCESS")];
        assert_eq!(verdict(&required), Pending);
        // A failed check's name is plain text in a note.
        let name = format!(" `x`{}build ", char::from(10));
        let failed = [(name.as_str(), false, "FAILURE")];
        assert_eq!(verdict(&failed), Failed("'x' build".into()));
        // A merged head is evidence only when the same holds.
        let merged = |list: &[(&str, bool, &str)]| MergedPullRequest {
            number: 7,
            head: "c".into(),
            checks: checks(list),
        };
        let own = [("proofkin", false, "SUCCESS")];
        assert!(!merged(&[]).has_passing_checks());
        assert!(!merged(&own).has_passing_checks());
        assert!(merged(&passed).has_passing_checks());
    }

    #[test]
    fn a_merged_pull_request_says_which_ci_checks_decided_for_checks_that_fail_anyway() {
        let check = |name: &str, required: bool, result: &str| PullRequestCheck {
            name: name.into(),
            required,
            result: result.into(),
            millis: None,
        };
        let pull = |checks| MergedPullRequest {
            number: 7,
            head: "0123456789abcdef".into(),
            checks,
        };
        let passed = pull(vec![
            check("build", true, "SUCCESS"),
            check("lint", false, "FAILURE"),
            check("proofkin", true, "SUCCESS"),
        ]);
        assert_eq!(
            ci_decided(&["claims".into()], &passed),
            "The worker's check `claims` fails on the worker without the change too, so the \
             pull request's CI decided: it passed on its merged head `0123456789ab`: `build` \
             (required): SUCCESS."
        );
        let failed = pull(vec![
            check("test", false, "FAILURE"),
            check("docs", false, "SUCCESS"),
        ]);
        assert_eq!(
            ci_decided(&["claims".into(), "te`st".into()], &failed),
            "The worker's checks `claims`, `te'st` fail on the worker without the change too, \
             so the pull request's CI decided: it failed on its merged head `0123456789ab`: \
             `test`: FAILURE, `docs`: SUCCESS."
        );
        let none = ci_decided(&["claims".into()], &pull(Vec::new()));
        let decided = "CI decided: no CI check was reported on its merged head `0123456789ab`.";
        assert!(none.ends_with(decided), "{none}");
        // Issue #1049: checks the boss left to the pull request's CI say that CI was their
        // gate, with its verdict.
        assert_eq!(
            ci_left(&["claims".into()], &passed),
            "The work's check `claims` was left to the pull request's CI, so that CI was the \
             gate: it passed on its merged head `0123456789ab`: `build` (required): SUCCESS."
        );
        assert!(
            ci_left(&["claims".into(), "test".into()], &failed)
                .starts_with("The work's checks `claims`, `test` were left to the pull")
        );
    }

    #[test]
    fn ci_started_needs_a_check_other_than_proofkin_on_the_head() {
        fn checks(nodes: serde_json::Value) -> serde_json::Value {
            json!({"state": "SUCCESS", "contexts": {"nodes": nodes}})
        }
        let head = "a".repeat(40);
        let pr = |oid: &str, rollup: serde_json::Value| {
            json!({
                "headRefOid": head,
                "commits": {"nodes": [{"commit": {"oid": oid, "statusCheckRollup": rollup}}]},
            })
        };
        assert!(!ci_started(&pr(&head, serde_json::Value::Null)));
        assert!(!ci_started(&pr(&head, checks(json!([])))));
        let own = json!([{"context": "proofkin"}, {"context": "ProofKin"}]);
        assert!(!ci_started(&pr(&head, checks(own))));
        let ci = json!([{"context": "proofkin"}, {"name": "test"}]);
        assert!(ci_started(&pr(&head, checks(ci.clone()))));
        let status = json!([{"context": "ci/build"}]);
        assert!(ci_started(&pr(&head, checks(status))));
        // Checks GitHub reports for another commit aren't this head's.
        assert!(!ci_started(&pr(&"b".repeat(40), checks(ci))));
    }

    /// A lessons repair a boss before #3032 sent, or saved, still reads, with no refusal; one
    /// without a refusal is sent as before, and one with it keeps it.
    #[test]
    fn lessons_repair_without_last_refusal_parses() {
        let stored = json!({
            "pull": {"number": 7, "url": "https://github.com/o/r/pull/7"},
            "file": ".proofkin/skills/dev.md", "head": "c0ffee", "round": 2,
        });
        let repair: LessonsRepair = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!((repair.round, repair.last_refusal.as_deref()), (2, None));
        assert_eq!(serde_json::to_value(&repair).unwrap(), stored);
        let refused = LessonsRepair {
            last_refusal: Some("lesson 4's new line has 412 characters; the limit is 300".into()),
            ..repair
        };
        let sent = serde_json::to_value(&refused).unwrap();
        assert_eq!(
            serde_json::from_value::<LessonsRepair>(sent).unwrap(),
            refused
        );
    }

    #[test]
    fn waits_are_said_in_whole_seconds_or_minutes() {
        assert_eq!(duration_words(CHECKS_START_WAIT), "30 minutes");
        assert_eq!(duration_words(Duration::from_secs(60)), "1 minute");
        assert_eq!(duration_words(Duration::from_secs(61)), "2 minutes");
        assert_eq!(duration_words(Duration::from_millis(59_500)), "1 minute");
        assert_eq!(duration_words(Duration::from_secs(45)), "45 seconds");
        assert_eq!(duration_words(Duration::from_millis(1)), "1 second");
        assert_eq!(duration_words(Duration::ZERO), "0 seconds");
    }

    /// A pull request step's events (#2522) are those of its folder's linked repository, on the
    /// agent's hub; a folder that isn't linked has none. The step looks every 60 s while that
    /// repository's subscription is down, every 5 to 10 minutes while it is up, the same each
    /// time for the same pull request, and every 60 s again once it drops.
    #[test]
    fn a_step_looks_every_5_to_10_minutes_while_its_repository_listens_and_every_minute_once_it_drops()
     {
        let tmp = tempfile::tempdir().unwrap();
        let profile = crate::Profile::open_in(tmp.path(), "laptop").unwrap();
        crate::github::RepoStore {
            repos: vec![Repo {
                name: "app".into(),
                slug: "Octo/App".into(),
                host: "github.com".into(),
                path: tmp.path().join("app"),
                branch: "main".into(),
            }],
        }
        .save(&profile.repos_path())
        .unwrap();
        let pulls = ProfilePulls::new(profile);
        let (_, repo) = pulls.events("app").expect("a linked folder has events");
        assert_eq!(repo, "github.com/Octo/App");
        assert!(pulls.events("docs").is_none());

        let url = "https://github.com/octo/app/pull/7";
        let hub = crate::github_events::Hub::default();
        let hold = hub.hold(&repo);
        assert_eq!(pulls.poll_every(hold.listening(), url), POLL);
        assert_eq!(POLL, Duration::from_secs(60));
        hub.connected(&repo, 100);
        let up = pulls.poll_every(hold.listening(), url);
        assert!(
            (Duration::from_secs(5 * 60)..=Duration::from_secs(10 * 60)).contains(&up),
            "{up:?}"
        );
        assert_eq!(pulls.poll_every(hold.listening(), url), up);
        hub.looking(&repo, crate::github_events::Why::Disconnected, None);
        assert_eq!(
            pulls.poll_every(hold.listening(), url),
            Duration::from_secs(60)
        );
    }

    /// The tests' fake gh (`tests/fixtures/repo_account_gh.cjs`) in `dir`, with `signed_in`
    /// (host to login to token).
    fn gh_in(dir: &Path, signed_in: serde_json::Value) -> Cli {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("signed-in.json"), signed_in.to_string()).unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("repo_account_gh.cjs");
        let log = dir.join("gh.jsonl");
        Cli::with_program(
            "node",
            vec![script.display().to_string(), log.display().to_string()],
        )
    }

    /// A profile named `name` under `root`, signed in to GitHub as alice on github.com.
    fn signed_in_as_alice(root: &Path, name: &str) -> crate::Profile {
        let mut profile = crate::Profile::open_in(root, name).unwrap();
        profile.config.github = Some(crate::profile::GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        profile.save().unwrap();
        profile
    }

    /// One repository per account (#2191): a member signed in to GitHub as alice on github.com
    /// has a repository on a GHE.com host that it cloned with octo, kept as that repository's
    /// account. Its pull request step pushes, opens the pull request and runs its rounds with
    /// octo on that host, and its commits there are octo's; the boss, signed in as alice too,
    /// merges with octo, the account it connected the repository to, and stops once that
    /// changes. Their repository on github.com still takes alice.
    #[tokio::test]
    async fn a_repository_connected_to_its_own_github_account_is_pushed_opened_merged_and_committed_with_it()
     {
        let tmp = tempfile::tempdir().unwrap();
        let gh = gh_in(
            &tmp.path().join("gh"),
            json!({
                "github.com": {"alice": "gh-alice-token"},
                "octo-corp.ghe.com": {"octo": "gh-octo-token"},
            }),
        );
        let profiles = tmp.path().join("profiles");
        let member = signed_in_as_alice(&profiles, "laptop");
        let linked = |name: &str, host: &str, slug: &str| Repo {
            name: name.into(),
            slug: slug.into(),
            host: host.into(),
            path: tmp.path().join(name),
            branch: "main".into(),
        };
        crate::github::RepoStore {
            repos: vec![
                linked("app", "octo-corp.ghe.com", "octo/app"),
                linked("proofkin", "github.com", "mcbelton/proofkin"),
            ],
        }
        .save(&member.repos_path())
        .unwrap();
        let repo = crate::repo_account::RepoRef {
            host: "octo-corp.ghe.com".into(),
            slug: "octo/app".into(),
        };
        let octo = crate::repo_account::RepoAccount::GhAuth {
            user: "octo".into(),
        };
        let store = crate::repo_account::OsCredentialStore::new(member.clone());
        crate::repo_account::keep_login(&member.dir, &repo, octo.clone(), &store).unwrap();

        // Its pull request step and rounds push and call GitHub with octo, on its host.
        let pulls = ProfilePulls::with_gh(member.clone(), gh.clone());
        let (_, creds) = pulls.merge_repository("app").await.unwrap();
        assert_eq!(
            (
                creds.user.as_str(),
                creds.host.as_str(),
                creds.token().await.unwrap().as_str()
            ),
            ("octo", "octo-corp.ghe.com", "gh-octo-token")
        );
        let header = (
            "GIT_CONFIG_KEY_0".to_owned(),
            "http.https://octo-corp.ghe.com/.extraheader".to_owned(),
        );
        assert!(creds.git_env_with("gh-octo-token").contains(&header));
        let (_, creds) = pulls.merge_repository("proofkin").await.unwrap();
        assert_eq!(
            (
                creds.user.as_str(),
                creds.host.as_str(),
                creds.token().await.unwrap().as_str()
            ),
            ("alice", "github.com", "gh-alice-token")
        );

        // Its commits are octo's on that host, and alice's in its other folder. (gh has no
        // token for them here, so GitHub isn't asked about them.)
        use crate::authorship::OwnerAccount;
        let nobody = gh_in(&tmp.path().join("gh-nobody"), json!({}));
        let authors = crate::authorship::ProfileAccount::with_gh(member.clone(), nobody);
        let author = |user: crate::authorship::GithubUser| {
            crate::authorship::GitSettings::default().identity(Some(&user))
        };
        let octo_author = author(authors.github_for("app").await.unwrap());
        assert_eq!(
            (octo_author.name.as_str(), octo_author.email.as_str()),
            ("octo", "octo@users.noreply.octo-corp.ghe.com")
        );
        let alice_author = author(authors.github_for("proofkin").await.unwrap());
        assert_eq!(alice_author.email, "alice@users.noreply.github.com");

        // The boss merges with the account it connected the repository to.
        let boss = signed_in_as_alice(&profiles, "boss");
        let boss_store = crate::repo_account::OsCredentialStore::new(boss.clone());
        crate::repo_account::connect(&boss.dir, &repo, octo, None, &boss_store, &gh)
            .await
            .unwrap();
        let merges = merge_host_with(&boss, "octo-corp.ghe.com", "octo/app", &gh)
            .await
            .unwrap();
        let github = merges.github().unwrap();
        assert_eq!(
            (
                github.user.as_str(),
                github.host.as_str(),
                github.token().await.unwrap().as_str()
            ),
            ("octo", "octo-corp.ghe.com", "gh-octo-token")
        );
        assert_eq!(merges.account_words(), "GitHub account octo");
        merges.confirm_account(&boss, "octo/app").unwrap();
        let own = merge_host_with(&boss, "github.com", "mcbelton/proofkin", &gh)
            .await
            .unwrap();
        assert_eq!(own.github().unwrap().user, "alice");
        own.confirm_account(&boss, "mcbelton/proofkin").unwrap();

        // Connected to another account meanwhile, it no longer merges with octo.
        let hubot = crate::repo_account::RepoAccount::GhAuth {
            user: "hubot".into(),
        };
        crate::repo_account::keep_login(&boss.dir, &repo, hubot, &boss_store).unwrap();
        let changed = merges.confirm_account(&boss, "octo/app").unwrap_err();
        assert!(
            format!("{changed:#}").contains("account changed"),
            "{changed:#}"
        );
        own.confirm_account(&boss, "mcbelton/proofkin").unwrap();
    }
}
