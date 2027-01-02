//! LLM agent backends: GitHub Copilot (official Rust SDK), Claude Agent SDK and
//! OpenAI Codex SDK (official TypeScript SDKs, reached through the Node bridge).

mod activity;
pub mod bridge;
pub mod changes;
pub mod copilot;
pub mod images;
pub mod mcp_calls;
pub mod policy;
pub mod sandbox_notice;
pub mod timing;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

pub use activity::ActivityReporter;
#[cfg(test)]
pub(crate) use activity::CallTimeout;
pub(crate) use activity::ModelSilent;
pub use bridge::Bridge;
pub use copilot::CopilotBackend;

use copilot::renewal::CliSource;

use crate::auth::ProviderTools;
use crate::mcp::McpServer;
use crate::profile::{CopilotCredentials, Profile};

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Copilot,
    Claude,
    Codex,
}

impl std::fmt::Display for Provider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(match self {
            Provider::Copilot => "copilot",
            Provider::Claude => "claude",
            Provider::Codex => "codex",
        })
    }
}

/// What the executing agent lets an LLM do. Always decided by the agent that runs
/// the task (its `--access` ceiling and each peer's grant), never by the requester.
/// File access is confined to the workspace and credential files are refused at
/// every level (see [`policy`]).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Default,
    Serialize,
    Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum Access {
    /// Read and search files in the workspace.
    #[default]
    ReadOnly,
    /// Also create and edit files in the workspace (no shell commands).
    WorkspaceWrite,
    /// Also run shell commands, inside each provider's OS sandbox (writes only in the
    /// workspace, no network, no bypass).
    Full,
}

impl std::fmt::Display for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(match self {
            Access::ReadOnly => "read-only",
            Access::WorkspaceWrite => "workspace-write",
            Access::Full => "full",
        })
    }
}

/// A unit of LLM work, local or delegated to a peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmTask {
    pub provider: Provider,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The reasoning effort it works at (one of [`crate::models::EFFORTS`]; default: the
    /// worker's for the provider, else the model's own). A model that supports fewer
    /// takes the nearest it supports below it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// An explicit chat effort must not be fitted or retried at the default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exact_effort: bool,
    /// The context window it runs on (one of [`crate::models::CONTEXTS`]; default: the
    /// worker's for the provider, else the largest the model offers). The worker resolves
    /// it for the model the task runs on, as its provider describes that model, and runs
    /// a window it doesn't allow on the largest it does. Older workers ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<String>,
    /// A chat question is dispatched without a share workspace, memory, or tools.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub question_only: bool,
    /// With a chat question asked in a conversation: its model may read the conversation's
    /// earlier turns, by their numbers, with the recall tool, whose calls the worker passes
    /// back to the requester, which answers them with what this worker may see (see
    /// [`crate::chats::recall`]). Older workers ignore it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recall: bool,
    /// For delegated tasks: the peer's shared folder to run in (default: its `data` share).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<String>,
    /// Fetch even if the linked clone fetched recently: this step waits for a merged
    /// pull request. Older workers ignore it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refresh_before_start: bool,
    /// Names of the folder's owner-defined checks the worker's runtime runs after the
    /// model, as evidence (see [`crate::evidence`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    /// How many model attempts to make (default 1, at most
    /// [`crate::evidence::MAX_ATTEMPTS`]); each retry gets the failures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    /// The plan step that needs this task to leave work it can use. Older workers ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_required_by: Option<String>,
    /// The plan sends the work to a later pull request step in this folder.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub for_pull_request: bool,
    /// The files its plan step names as files it changes, as the requester counted them in the
    /// step's own words ([`crate::plan::waits::files_changed`]). Of a repository's `.proofkin/`,
    /// whose plan conventions and skills every later step follows, its model may change these
    /// files and no other (see [`policy::Workspace::with_changes`]). Older requesters don't
    /// send them, and older workers change nothing there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    /// Local only: the round's file-tool policies report denied writes here.
    #[serde(skip)]
    pub(crate) write_refusals: Option<policy::WriteRefusals>,
    /// The files of `.proofkin/` the patch [`LlmTask::patch`] may change: those the steps whose
    /// work it is, along the chain of earlier work it holds (the step it applies and those that
    /// one applied, or this step's own and those it applied, for its own earlier work), changed
    /// in their own commits and named as files they change, each file by every step that
    /// changed it, as the requester recorded their work and the plan allowed them to (#2795,
    /// #2899). What the model changes itself is still checked against [`LlmTask::changes`].
    /// Older requesters don't send them (None): then the patch is checked against
    /// [`LlmTask::changes`], as older workers do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_changes: Option<Vec<String>>,
    /// Of the folder's checks its pull requests' CI also runs, those the requester leaves to
    /// that CI instead of [`LlmTask::checks`]: the worker doesn't run them, and its signed
    /// evidence says so (see [`crate::evidence::Evidence::left_to_ci`]). Only peers whose
    /// folder names such checks are sent them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_to_ci: Vec<String>,
    /// The requester knows a check its worker leaves to the pull request's CI when it times
    /// out after the model finished ([`crate::evidence::CheckResult::timed_out_to_ci`], #2790),
    /// and a check changed that leaves its selection to that CI, which the worker records in
    /// [`crate::evidence::Evidence::left_to_ci`]; it verifies records that say so. Older
    /// requesters don't send it, so their workers fail such a step as before; older workers
    /// ignore it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub timeouts_to_ci: bool,
    /// The requester knows [`crate::evidence::Evidence::left_to_ci_warning`], and verifies a
    /// record that has it. Older requesters don't send this, and would fail to verify the
    /// record, so their workers leave the warning to the step's output; older workers ignore it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left_to_ci_warnings: bool,
    /// The requester verifies a record that signs a check as not affected, unrun because the
    /// step's change touches none of the files it checks (#2884, see [`crate::check_scope`]
    /// and [`crate::evidence::Evidence::not_affected`]). Older requesters don't send it, and
    /// their workers run every check as before; older workers ignore it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skips_unaffected: bool,
    /// Of [`LlmTask::checks`], those that run whatever the step changes (`force=`, or the plan
    /// conventions' `force:`, #2884): never signed as not affected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forced: Vec<String>,
    /// A patch (e.g. from another peer's step) applied in the task's own worktree
    /// before the model starts, so the work can be checked independently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    /// The patch is this step's own finished work, kept from an earlier run (#2176): a
    /// resumed run makes the branch of its pull request step again from it on another member.
    /// The worker commits it as it is, without the model, unless it no longer applies cleanly:
    /// then the model resolves its conflicts. Workers before [`KEPT_WORK_SINCE`] ignore it and
    /// run the model on it, so placement doesn't send them one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept_work: bool,
    /// For a step that applies the work of several earlier steps (`apply=a,b`, #2309): the
    /// others' work, which the worker merges onto [`LlmTask::patch`], the first's, in order,
    /// leaving their conflicts for the model. Workers before [`FAN_IN_SINCE`] ignore it, so
    /// placement doesn't send them such a step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fan_in: Option<FanIn>,
    /// The work an earlier attempt of the step left on its member, this one or another, when its
    /// timeout cut it short (#4837). The worker applies it in place of [`LlmTask::patch`], which
    /// it holds, and its model goes on from it; or, when it doesn't apply whole, starts as it
    /// would without it and says why ([`crate::protocol::Progress::patch_refused`]). Workers
    /// before [`TAKEN_UP_SINCE`] ignore it, so they aren't sent one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_up: Option<Box<TakenUp>>,
    /// A fan-in step's join (`apply=a,b`, #2974): each attempt after one whose checks failed
    /// runs on the plan's code model ([`JoinRetry`]), told the failures and that it may change
    /// what they name. Its result names the checks run on the joined work. Older workers ignore
    /// it: their retries run on the step's own model, told the failures as any step's are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_retry: Option<JoinRetry>,
    /// Names of the folder's owner-defined MCP servers the model may use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    /// A team step: the worker (a lead) runs its folder's team plan for it instead of
    /// a model (see [`crate::team`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<crate::team::TeamRequest>,
    /// The task's own first line, cut at a sentence or a word (see [`title_of`], at most
    /// 100 characters); the worker uses it as the subject of its commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The subject of its commit when that isn't its title: the title of the issue a plan
    /// step works on (`issue=#N`, see [`crate::tracker`]). The worker then puts the title
    /// under it, in the commit's body. Older workers ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Work context the requester put in the prompt (Microsoft 365 through Work IQ): where
    /// it is and what it held. The worker records its hash in the signed evidence, never its
    /// content (see [`crate::evidence::ContextUse`]). Older workers ignore it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<crate::evidence::ContextRef>,
    /// The Microsoft 365 labels of what the task holds, as its requester's plan marks it
    /// (`unlabeled` for such content without a label, `unknown` for content whose labels
    /// aren't known): marked topics, `@workiq` answers and results that held such content.
    /// The worker's signed evidence repeats them, and its memory marks what it learns from
    /// the task with them. Older workers ignore it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub m365: Vec<String>,
    /// Issues the work is for (`owner/repo#N`, see [`crate::tracker`]): the worker's
    /// commit references them, and a pull request from its branch closes them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
    /// A pull request step: the worker opens the pull request from the branch an earlier
    /// step's task committed to, and follows it until it is merged or closed, instead of
    /// running a model (see [`crate::pulls`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<Box<crate::pulls::PullRequestAsk>>,
    /// Ask for signed pull request CI evidence, including in a team's run. Older
    /// requesters don't know about that signed field, so peers send it only on request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub record_pull_request_checks: bool,
    /// With a pull request step: its signed CI evidence also has how long each check took
    /// (see [`crate::pulls::PullRequestCheck::millis`]), which a requester that leaves
    /// checks to CI compares with its workers' times. Older requesters don't ask for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub record_ci_times: bool,
    /// The agent the task acts as, as its requester resolved it (`agent=` on a plan step):
    /// a factory agent's `name@version`, else the agent's name. The worker's signed evidence
    /// and its audit name it (a deployed agent names its own release instead). Older
    /// workers ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The factory release the task's plan step is pinned to (`agent=name@version`, #3048),
    /// as its requester checked it before sending: [`LlmTask::agent`] is its label. The worker
    /// refuses the task if it runs another release of its own, and its signed evidence
    /// records this one ([`crate::evidence::Evidence::release`]). Older requesters don't send
    /// it, so their records sign as before; older workers ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<crate::plan::AgentRelease>,
    /// The skills the task's step follows, as its requester resolved them (`skill=` on a plan
    /// step, and its agent's): with any, the worker leaves out the skill its owner saved for
    /// the folder (see [`crate::repo_skill`]). Older requesters don't send them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// Where each of those skills is in the prompt: a skill of the same name in the folder's
    /// repository takes its place unless the requester's overrides it (see
    /// [`crate::repository_skills`]). Older requesters don't send them; older workers ignore
    /// them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skill_sections: Vec<crate::skills::SkillSection>,
    /// The topics and profile skills of its requester's owner its prompt carries (#1551), by
    /// name, size and hash: the worker keeps them, as its own topics or in what its memory
    /// learns, only once its owner approves that (see [`crate::agent::ReceivedKnowledge`]).
    /// Older requesters don't send them; older workers ignore them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<crate::knowledge::scope::SharedKnowledge>,
    /// A turn of the requester's lead session: the worker runs the model read-only in the
    /// folder and passes its calls to the lead's tools back to the requester, which runs
    /// them (see [`crate::protocol::Message::LeadCall`]). Older workers aren't sent one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<LeadTurn>,
    /// The task only reads (a plan step's `access=read`, such as an Inbox answer's): the worker
    /// runs its model read-only in the folder, whatever its requester may do there, with read
    /// tools only, no shell and no writes, and refuses it with MCP servers, checks or earlier
    /// work. Workers before [`READ_ONLY_SINCE`] ignore it, so placement doesn't send them one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    /// Checks run on demand: the worker runs [`LlmTask::checks`] in the folder, on its
    /// default branch or a pull request's branch, with no model, and signs their results
    /// (see [`crate::check_run`]). Older workers aren't sent one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_run: Option<CheckRun>,
    /// The images sent with the turn or task (#1401), carried only in the request to the peer
    /// that runs it, whose runner attaches them to its model's run (see [`images`]). Only a
    /// task a model runs carries any, and only to a peer that takes them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<crate::images::NewImage>,
}

/// The first release whose workers commit a task's kept work without the model
/// ([`LlmTask::kept_work`]).
pub const KEPT_WORK_SINCE: &str = "0.56.14";

/// The first release whose workers merge the work of the other steps a fan-in applies onto the
/// first's ([`LlmTask::fan_in`]): the release after 0.56.16, which shipped without it.
pub const FAN_IN_SINCE: &str = "0.56.17";

/// The first release whose workers run a task that only reads ([`LlmTask::read_only`])
/// read-only, whatever their requester may do in its folder.
pub const READ_ONLY_SINCE: &str = "0.56.26";

/// The first release whose workers go on from the patch of the work an earlier attempt left
/// ([`LlmTask::taken_up`]).
pub const TAKEN_UP_SINCE: &str = "0.56.46";

/// The work an earlier attempt of a step left, as a patch ([`LlmTask::taken_up`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakenUp {
    /// The member that made it, for the step's prompt.
    pub member: String,
    /// The commit that member kept, as a patch from the commit it was made on.
    pub patch: String,
    /// The files of `.proofkin/` it may change, as [`LlmTask::patch_changes`] says for
    /// [`LlmTask::patch`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
}

/// What a step that applies the work of several earlier steps (`apply=a,b`, #2309) merges onto
/// the first one's work, [`LlmTask::patch`]: each other step's, in the order the step names
/// them (see [`crate::worktree::Worktree::merge_work`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanIn {
    /// The step whose work [`LlmTask::patch`] is: the one it starts from.
    pub first: String,
    /// The other steps' work, merged onto it in this order.
    pub merges: Vec<StepWork>,
}

/// The model and reasoning effort a fan-in's attempts after one whose checks failed run on
/// ([`LlmTask::join_retry`], #2974): the plan's code model, one of the task's own provider,
/// never the light one the join was written with. None: the worker's default for the task's
/// provider, which its result names as such.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct JoinRetry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// The work of one of the steps a [`FanIn`] merges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepWork {
    pub step: String,
    /// Its commit, as a patch from the commit it was made on.
    pub patch: String,
    /// The earlier work in `patch` the worktree has already, from the work merged before it
    /// (an earlier step's both build on), as a patch from the same commit: only what `patch`
    /// adds to it is merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<String>,
    /// The files of `.proofkin/` `patch` may change: those this step and the chain of earlier
    /// work in `patch` changed in their own commits and named, each file by every step that
    /// changed it (as [`LlmTask::patch_changes`] for the first's). None from older requesters:
    /// then it is checked against [`LlmTask::changes`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<Vec<String>>,
}

/// Where checks run on demand run: the folder's default branch, or a branch (a pull
/// request's) the worker fetches.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CheckRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// What a worker learns of the lead session whose turn it runs: enough to name it in its
/// audit, never the requester's token for its tools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeadTurn {
    /// The session's title.
    pub session: String,
}

/// A task's title: the first line of `text`, trimmed. It ends at the first sentence end
/// (`.`, `?` or `!` followed by a space) that comes after at least 20 and within the first
/// 100 characters, without the punctuation. Otherwise a line over 100 characters is cut at
/// its last space within 99 characters (at the 99th character if that space is before the
/// 50th) and gets an ellipsis. Shorter lines stay as they are.
pub fn title_of(text: &str) -> String {
    let chars: Vec<char> = text
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .chars()
        .collect();
    let ends_sentence = |i: usize| matches!(chars[i], '.' | '?' | '!') && chars[i + 1] == ' ';
    let last = chars.len().saturating_sub(1).min(100);
    if let Some(end) = (20..last).find(|&i| ends_sentence(i)) {
        return chars[..end]
            .iter()
            .collect::<String>()
            .trim_end()
            .to_string();
    }
    if chars.len() <= 100 {
        return chars.into_iter().collect();
    }
    let cut = match chars[..99].iter().rposition(|&c| c == ' ') {
        Some(space) if space >= 49 => space,
        _ => 99,
    };
    let mut title: String = chars[..cut]
        .iter()
        .collect::<String>()
        .trim_end()
        .to_string();
    title.push('…');
    title
}

impl LlmTask {
    pub fn new(provider: Provider, prompt: impl Into<String>) -> Self {
        Self {
            provider,
            prompt: prompt.into(),
            model: None,
            effort: None,
            exact_effort: false,
            context_window: None,
            question_only: false,
            recall: false,
            share: None,
            refresh_before_start: false,
            checks: Vec::new(),
            attempts: None,
            work_required_by: None,
            for_pull_request: false,
            changes: Vec::new(),
            write_refusals: None,
            patch_changes: None,
            left_to_ci: Vec::new(),
            timeouts_to_ci: false,
            left_to_ci_warnings: false,
            skips_unaffected: false,
            forced: Vec::new(),
            patch: None,
            kept_work: false,
            fan_in: None,
            taken_up: None,
            join_retry: None,
            mcp: Vec::new(),
            team: None,
            title: None,
            subject: None,
            context: Vec::new(),
            m365: Vec::new(),
            issues: Vec::new(),
            pull_request: None,
            record_pull_request_checks: false,
            record_ci_times: false,
            agent: None,
            release: None,
            skills: Vec::new(),
            skill_sections: Vec::new(),
            shared: Vec::new(),
            lead: None,
            read_only: false,
            check_run: None,
            images: Vec::new(),
        }
    }

    /// Whether a model does the task: not a team step's (its lead's team does it), a
    /// pull request step's (the worker opens the pull request) nor checks run on demand.
    pub fn runs_model(&self) -> bool {
        self.team.is_none() && self.pull_request.is_none() && self.check_run.is_none()
    }

    /// Checks run on demand in `share` on `branch` (default: its default branch).
    pub fn check_run(share: &str, checks: Vec<String>, branch: Option<String>) -> Self {
        // The folder and branch are in the prompt, so the signed record (by its hash) names
        // them too.
        let mut prompt = format!("Run checks {} in folder {share}", checks.join(", "));
        if let Some(branch) = &branch {
            prompt += &format!(" on branch {branch}");
        }
        let mut task = Self::new(Provider::Copilot, prompt);
        task.title = Some(task.prompt.clone());
        task.share = Some(share.to_owned());
        task.checks = checks;
        task.check_run = Some(CheckRun { branch });
        task
    }

    pub fn in_share(mut self, share: impl Into<String>) -> Self {
        self.share = Some(share.into());
        self
    }

    pub fn with_checks(mut self, checks: Vec<String>, attempts: Option<u32>) -> Self {
        self.checks = checks;
        self.attempts = attempts;
        self
    }
}

/// Where and with what access a task runs. Decided by the agent that runs it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskContext {
    pub access: Access,
    /// Folder the task works in: a shared folder for peers' tasks, `--workspace` for local ones.
    pub workspace: PathBuf,
    /// The MCP servers the task may use, already checked against its folder and access.
    pub mcp: BTreeMap<String, McpServer>,
    /// Local sign-off review: only file tools in a temporary folder, even on Codex.
    pub review_files: bool,
    /// Told the id of each model session the task's runs start, so its agent keeps their logs
    /// while the task runs or its result waits for its requester (see
    /// [`crate::housekeeping`]). None: nobody asks.
    pub sessions: Option<crate::housekeeping::SessionIds>,
    /// Told what the task's model runs spend their time on: tool calls, model turns (see
    /// [`timing`]). None: nobody asks.
    pub timing: Option<timing::TimingRecorder>,
    /// The peer that asked for the task: a digital worker follows only the skills whose sharing
    /// reaches it (see [`crate::workers::instructions`]). None: this agent's own user.
    pub requester: Option<iroh::EndpointId>,
}

impl TaskContext {
    pub fn new(access: Access, workspace: impl Into<PathBuf>) -> Self {
        Self {
            access,
            workspace: workspace.into(),
            mcp: BTreeMap::new(),
            review_files: false,
            sessions: None,
            timing: None,
            requester: None,
        }
    }

    pub(crate) fn for_review(workspace: impl Into<PathBuf>) -> Self {
        let mut ctx = Self::new(Access::ReadOnly, workspace);
        ctx.review_files = true;
        ctx
    }
}

/// A model run its provider stopped at its time limit (Copilot's hour).
#[derive(Debug)]
pub struct ModelTimeout(pub String);

impl std::fmt::Display for ModelTimeout {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ModelTimeout {}

/// What a model run gave back: its answer, the model that gave it, if the provider
/// says (several, comma-separated, if the run used more than one), the reasoning
/// effort it worked at, if known, the context window it ran on, as far as the provider
/// says, and what it used, if the provider reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ran {
    pub output: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub context: Option<crate::models::ContextUsed>,
    pub usage: Option<Usage>,
    /// Where the model's own words end in `output`, if this agent added its own after them.
    pub answer_end: Option<usize>,
}

impl Ran {
    pub fn new(output: impl Into<String>, model: Option<String>) -> Self {
        Self {
            output: output.into(),
            model: model.map(|m| clean_model(&m)).filter(|m| !m.is_empty()),
            effort: None,
            context: None,
            usage: None,
            answer_end: None,
        }
    }

    /// The model's own words, without what this agent added after them.
    pub fn answer(&self) -> &str {
        self.answer_end
            .and_then(|end| self.output.get(..end))
            .unwrap_or(&self.output)
    }

    /// The run, saying it worked at `effort` (dropped if it isn't a reasoning effort).
    pub fn with_effort(mut self, effort: Option<String>) -> Self {
        self.effort = effort
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| crate::models::check_effort(e).is_ok());
        self
    }

    /// The run, saying the context window it ran on (see
    /// [`crate::models::ContextUsed::of`]).
    pub fn with_context(mut self, context: Option<crate::models::ContextUsed>) -> Self {
        self.context = context;
        self
    }

    /// The run, saying what it used (none if that says nothing; see [`Usage::checked`]).
    pub fn with_usage(mut self, usage: Option<Usage>) -> Self {
        self.usage = usage.and_then(Usage::checked);
        self
    }

    /// The model as results name it: with the effort it worked at and the context window
    /// it ran on (see [`crate::models::shown_model`]).
    pub fn shown_model(&self) -> Option<String> {
        crate::models::shown_model(
            self.model.clone(),
            self.effort.as_deref(),
            self.context.as_ref(),
        )
    }
}

/// A model name as a provider or a peer gives it, safe to show anywhere (the web UI,
/// Markdown, a terminal): only the characters model names use (letters, digits,
/// `-._:/@+()`, and spaces and commas between several), at most 100 of them.
pub fn clean_model(model: &str) -> String {
    model
        .chars()
        .filter(|c| c.is_alphanumeric() || " -._:/@+,()".contains(*c))
        .take(100)
        .collect::<String>()
        .trim()
        .to_owned()
}

impl From<String> for Ran {
    fn from(output: String) -> Self {
        Self::new(output, None)
    }
}

/// What model runs used, as their provider reported it: tokens, and the cost where the
/// provider says. What a provider doesn't report is left out, never zero, and a run
/// whose provider reports nothing has no usage at all. It never holds any text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// Tokens the model read, those from its prompt cache included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    /// Of those, the ones read from its prompt cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    /// Tokens it wrote, its reasoning included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// GitHub Copilot premium requests, with the model's multiplier applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub premium_requests: Option<f64>,
    /// What the provider estimates it cost, in US dollars (the Claude Agent SDK does).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// The context window the run had, in tokens, as its provider reported it (the
    /// largest of several runs'), so reports can tell runs on larger windows apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// The provider's context tier the run asked for (Copilot's, e.g. `long_context`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tier: Option<String>,
}

// Its amounts are numbers: JSON has no NaN, and `from_json` keeps only finite ones.
impl Eq for Usage {}

impl Usage {
    /// Whether it says nothing.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `self` and `other` together: each figure summed where either reports it.
    pub fn plus(&self, other: &Usage) -> Usage {
        fn tokens(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            match (a, b) {
                (Some(a), Some(b)) => Some(a.saturating_add(b)),
                (a, b) => a.or(b),
            }
        }
        fn amount(a: Option<f64>, b: Option<f64>) -> Option<f64> {
            match (a, b) {
                (Some(a), Some(b)) => Some(a + b),
                (a, b) => a.or(b),
            }
        }
        // The larger window, with its tier.
        let (context_window, context_tier) = if other.context_window > self.context_window {
            (other.context_window, other.context_tier.clone())
        } else {
            let tier = self.context_tier.clone();
            (
                self.context_window,
                tier.or_else(|| other.context_tier.clone()),
            )
        };
        Usage {
            input_tokens: tokens(self.input_tokens, other.input_tokens),
            cached_input_tokens: tokens(self.cached_input_tokens, other.cached_input_tokens),
            output_tokens: tokens(self.output_tokens, other.output_tokens),
            premium_requests: amount(self.premium_requests, other.premium_requests),
            cost_usd: amount(self.cost_usd, other.cost_usd),
            context_window,
            context_tier,
        }
    }

    /// Runs' usage together; none if none of them reported any.
    pub fn sum<'a>(usages: impl IntoIterator<Item = &'a Usage>) -> Option<Usage> {
        usages
            .into_iter()
            .fold(None, |total: Option<Usage>, u| {
                Some(total.map_or_else(|| u.clone(), |t| t.plus(u)))
            })
            .filter(|u| !u.is_empty())
    }

    /// Usage in JSON as the bridge reports it (the fields above), keeping only figures
    /// that are (see [`Usage::checked`]). None if no figure is.
    pub fn from_json(value: &serde_json::Value) -> Option<Usage> {
        let tokens = |key: &str| value.get(key).and_then(serde_json::Value::as_u64);
        let amount = |key: &str| value.get(key).and_then(serde_json::Value::as_f64);
        let tier = value
            .get("context_tier")
            .and_then(serde_json::Value::as_str);
        Usage {
            input_tokens: tokens("input_tokens"),
            cached_input_tokens: tokens("cached_input_tokens"),
            output_tokens: tokens("output_tokens"),
            premium_requests: amount("premium_requests"),
            cost_usd: amount("cost_usd"),
            context_window: tokens("context_window"),
            context_tier: tier.map(str::to_owned),
        }
        .checked()
    }

    /// The usage with only amounts that are finite and not negative (token counts are
    /// whole numbers already), and a context window and tier that make sense; none if
    /// nothing is left. For what peers and SDKs say.
    pub fn checked(mut self) -> Option<Usage> {
        for amount in [&mut self.premium_requests, &mut self.cost_usd] {
            if amount.is_some_and(|n| !n.is_finite() || n < 0.0) {
                *amount = None;
            }
        }
        let context = crate::models::ContextUsed::of(self.context_tier, self.context_window);
        (self.context_tier, self.context_window) = match context {
            Some(context) => (context.tier, context.tokens),
            None => (None, None),
        };
        Some(self).filter(|u| !u.is_empty())
    }

    /// For people, with only what it reports: "12,345 tokens in (10,000 cached),
    /// 678 tokens out, 1 premium request, $0.0123, 1,000,000-token context window
    /// (long_context)".
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        match (self.input_tokens, self.cached_input_tokens) {
            (Some(n), Some(c)) => parts.push(format!(
                "{} tokens in ({} cached)",
                thousands(n),
                thousands(c)
            )),
            (Some(n), None) => parts.push(format!("{} tokens in", thousands(n))),
            (None, Some(c)) => parts.push(format!("{} cached tokens in", thousands(c))),
            (None, None) => {}
        }
        if let Some(n) = self.output_tokens {
            parts.push(format!("{} tokens out", thousands(n)));
        }
        if let Some(n) = self.premium_requests {
            let shown = format!("{n:.2}");
            let shown = shown.trim_end_matches('0').trim_end_matches('.');
            let s = if shown == "1" { "" } else { "s" };
            parts.push(format!("{shown} premium request{s}"));
        }
        if let Some(usd) = self.cost_usd {
            parts.push(if usd < 1.0 {
                format!("${usd:.4}")
            } else {
                format!("${usd:.2}")
            });
        }
        match (self.context_window, &self.context_tier) {
            (Some(n), Some(tier)) => {
                parts.push(format!("{}-token context window ({tier})", thousands(n)))
            }
            (Some(n), None) => parts.push(format!("{}-token context window", thousands(n))),
            (None, Some(tier)) => parts.push(format!("{tier} context tier")),
            (None, None) => {}
        }
        parts.join(", ")
    }
}

/// `n` with its thousands separated by commas.
pub(crate) fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Runs [`LlmTask`]s. Implemented by [`SdkExecutor`]; tests can supply fakes.
#[async_trait]
pub trait Executor: Send + Sync {
    fn providers(&self) -> Vec<Provider>;
    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran>;
    /// Runs a task, recording activity if the provider reports it.
    async fn execute_with_activity(
        &self,
        task: &LlmTask,
        ctx: &TaskContext,
        _activity: Option<&ActivityReporter>,
    ) -> Result<Ran> {
        self.execute(task, ctx).await
    }

    /// What the task's activity says first of a run of `task` in `ctx`: each skill it leaves
    /// out, by name only.
    fn notes(&self, _task: &LlmTask, _ctx: &TaskContext) -> Vec<String> {
        Vec::new()
    }

    /// The shared provider bridge, if any. It can outlive any one task.
    fn bridge_pid(&self) -> Option<u32> {
        None
    }

    /// Runs tasks with these models from now on (see [`crate::models`]).
    fn set_models(&self, _models: crate::models::Models) {}
    /// The models `provider` offers this agent's account, if it lists them.
    async fn list_models(&self, _provider: Provider) -> Result<Vec<crate::models::Offered>> {
        Ok(Vec::new())
    }
}

pub struct ExecutorConfig {
    pub providers: Vec<Provider>,
    /// Path to `bridge/index.mjs`; needed for Claude and Codex.
    pub bridge_script: PathBuf,
    /// Identity whose private provider homes and credentials this agent uses.
    pub profile: Profile,
}

/// Executes tasks with the official Copilot, Claude Agent and Codex SDKs, using
/// provider instances private to this agent's profile. Each task brings its own
/// folder and access ([`TaskContext`]).
pub struct SdkExecutor {
    providers: Vec<Provider>,
    /// The profile's role, given to the model with every task.
    role: Option<String>,
    /// The profile, whose skills are read for each task if it is a digital worker's.
    profile: Option<Profile>,
    /// The profile's models per provider: the default and the ones tasks may ask for
    /// (changed while it runs: see [`Executor::set_models`]).
    models: std::sync::RwLock<crate::models::Models>,
    copilot: Option<Shared<CopilotBackend>>,
    /// Gives the credentials of another Copilot CLI and starts it; none in most tests'
    /// executors.
    copilot_source: Option<Arc<dyn CliSource>>,
    /// Finds the folders of the PowerShell 7, Node.js and Python its models' shells need, before
    /// each Copilot run: a CLI that started with others is replaced (#4895). None off Windows,
    /// whose shells need none of them.
    shell_folders: Option<Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>>,
    bridge: Option<Shared<Bridge>>,
    accounts: Vec<(Provider, String)>,
    /// What starts another bridge; none in a test's executor.
    config: Option<ExecutorConfig>,
}

/// How often another provider process is tried, and how long apart: the network may take a
/// while to return after a sleep.
const REPLACE_TRIES: u32 = 6;
const REPLACE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// A provider's process, which all runs share. One that stopped answering, after a sleep of the
/// machine or not, is replaced for the runs after it (#4360); it ends with its last run, a
/// bridge once the runs it was told to stop have too, or, if one doesn't, with all of them.
struct Shared<T> {
    current: std::sync::RwLock<Arc<T>>,
    replacing: tokio::sync::Mutex<()>,
}

impl<T> Shared<T> {
    fn new(process: T) -> Self {
        Self {
            current: std::sync::RwLock::new(Arc::new(process)),
            replacing: tokio::sync::Mutex::new(()),
        }
    }

    fn get(&self) -> Arc<T> {
        self.current.read().unwrap().clone()
    }

    /// The process for a new run: another one, from `start`, once this one is `frozen`.
    async fn working<Start>(
        &self,
        frozen: impl Fn(&T) -> bool,
        start: impl Fn() -> Start,
    ) -> Result<Arc<T>>
    where
        Start: Future<Output = Result<T>>,
    {
        let current = self.get();
        if !frozen(&current) {
            return Ok(current);
        }
        let _replacing = self.replacing.lock().await;
        let current = self.get();
        if !frozen(&current) {
            return Ok(current);
        }
        let mut tries = 1;
        let next = loop {
            match start().await {
                Ok(next) => break Arc::new(next),
                Err(error) if tries == REPLACE_TRIES => {
                    return Err(error.context("replacing the model process that stopped answering"));
                }
                Err(_) => tries += 1,
            }
            tokio::time::sleep(REPLACE_WAIT).await;
        };
        *self.current.write().unwrap() = next.clone();
        Ok(next)
    }

    /// The process for a new run once this one no longer does, as `stale` says, because its
    /// sign-in failed (#4476) or it lacks new tools (#4895): another one, if `start` gives one
    /// for it, tried once; else this one still.
    async fn renewed<Start>(
        &self,
        stale: impl Fn(&T) -> bool,
        start: impl Fn(Arc<T>) -> Start,
    ) -> Result<Arc<T>>
    where
        Start: Future<Output = Result<Option<T>>>,
    {
        let current = self.get();
        if !stale(&current) {
            return Ok(current);
        }
        let _replacing = self.replacing.lock().await;
        let current = self.get();
        if !stale(&current) {
            return Ok(current);
        }
        let Some(next) = start(current.clone()).await? else {
            return Ok(current);
        };
        let next = Arc::new(next);
        *self.current.write().unwrap() = next.clone();
        Ok(next)
    }
}

/// A profile's Copilot sign-in as it is now, which `auth login` may have changed since the agent
/// started (#4476).
struct CurrentSignIn(Profile);

#[async_trait]
impl CliSource for CurrentSignIn {
    async fn credentials(&self) -> Result<CopilotCredentials> {
        self.0.reload()?.credentials().await
    }

    async fn gh_credentials(&self) -> Result<Option<CopilotCredentials>> {
        self.0.reload()?.gh_credentials().await
    }

    async fn start(&self, creds: CopilotCredentials) -> Result<CopilotBackend> {
        self.0.start(creds).await
    }
}

/// The providers of `providers` that run through the Node bridge.
fn bridged(providers: &[Provider]) -> Vec<Provider> {
    (providers.iter().copied())
        .filter(|p| matches!(p, Provider::Claude | Provider::Codex))
        .collect()
}

impl SdkExecutor {
    /// Starts this agent's own provider instances and verifies each is signed in;
    /// fails (with the `auth login` command to run) instead of using another account.
    pub async fn start(config: ExecutorConfig) -> Result<Arc<Self>> {
        let mut providers = config.providers.clone();
        providers.sort();
        providers.dedup();
        let profile = &config.profile;
        let tools = ProviderTools::new(&config.bridge_script);
        let mut accounts = Vec::new();

        let copilot = if providers.contains(&Provider::Copilot) {
            let backend = profile.start(profile.credentials().await?).await?;
            accounts.push((Provider::Copilot, backend.account().await?));
            Some(Shared::new(backend))
        } else {
            None
        };
        let bridged = bridged(&providers);
        let bridge = if bridged.is_empty() {
            None
        } else {
            for &provider in &bridged {
                accounts.push((
                    provider,
                    tools.check(&profile.account_profile()?, provider).await?,
                ));
            }
            Some(Shared::new(Bridge::spawn_node(
                &config.bridge_script,
                profile.bridge_env(&bridged)?,
            )?))
        };
        Ok(Arc::new(Self {
            providers,
            role: profile.config.role.clone(),
            profile: Some(profile.clone()),
            models: std::sync::RwLock::new(profile.models()),
            copilot,
            copilot_source: Some(Arc::new(CurrentSignIn(profile.clone()))),
            shell_folders: cfg!(windows)
                .then(|| Arc::new(policy::BuildTools::shell_folders_now) as Arc<_>),
            bridge,
            accounts,
            config: Some(config),
        }))
    }

    /// What `call` gets of its Copilot CLI. A CLI keeps the token it started with: one whose
    /// last call failed on its sign-in is replaced first, once its profile has another token
    /// (#4476). [`copilot::renewal`] renews the GitHub CLI's tokens besides, also during a call.
    async fn on_copilot<T>(&self, call: impl Future<Output = Result<T>>) -> Result<T> {
        self.sign_in_again().await?;
        let called = call.await;
        if let Some(copilot) = &self.copilot {
            copilot.get().note_sign_in(&called);
        }
        called
    }

    /// Replaces its Copilot CLI if its sign-in failed and its profile has another token now,
    /// which must be of the same account.
    async fn sign_in_again(&self) -> Result<()> {
        let (Some(copilot), Some(source)) = (&self.copilot, self.copilot_source.as_deref()) else {
            return Ok(());
        };
        let sign_in = |last: Arc<CopilotBackend>| async move {
            // With no token to read, the last one's own failure says what is wrong.
            let creds = source.credentials().await.ok();
            let Some(creds) = creds.filter(|creds| !last.started_with(creds)) else {
                return Ok(None);
            };
            let backend = source.start(creds).await?;
            let account = (Provider::Copilot, backend.account().await?);
            if !self.accounts.contains(&account) {
                let account = account.1;
                bail!("Copilot is signed in as {account} now; restart the agent to use it");
            }
            eprintln!("  copilot: started another CLI, as its profile signed in again");
            Ok(Some(backend))
        };
        // Starting one is rare and its future large.
        Box::pin(copilot.renewed(CopilotBackend::is_signed_out, sign_in)).await?;
        Ok(())
    }

    /// Its Node bridge for a new run.
    async fn working_bridge(&self) -> Result<Arc<Bridge>> {
        let bridge = self.bridge.as_ref().context("no bridge is enabled")?;
        let start = || async {
            let config = (self.config.as_ref()).context("no profile to start it with")?;
            let env = config.profile.bridge_env(&bridged(&self.providers))?;
            let bridge = Bridge::spawn_node(&config.bridge_script, env)?;
            eprintln!("  bridge: started another one, as the last one stopped answering");
            Ok(bridge)
        };
        bridge.working(Bridge::is_frozen, start).await
    }

    /// Account each enabled provider is signed in as.
    pub fn accounts(&self) -> &[(Provider, String)] {
        &self.accounts
    }

    /// The models this agent's Copilot account may use (none without Copilot).
    pub async fn copilot_models(&self) -> Result<Vec<crate::models::Offered>> {
        match &self.copilot {
            Some(_) => {
                let ask = |copilot: Arc<CopilotBackend>| async move { copilot.list_models().await };
                self.on_copilot(self.ask_copilot(ask)).await
            }
            None => Ok(Vec::new()),
        }
    }

    /// Stops its Copilot CLI instance, for a command that started one only for a task
    /// (the Node bridge stops when the executor is dropped).
    pub async fn stop(&self) {
        if let Some(copilot) = &self.copilot {
            copilot.get().stop().await;
        }
    }

    /// An executor that runs Copilot only, with `copilot` (a fake CLI's: see
    /// [`copilot::fake_cli`]), with no role and any model.
    #[cfg(test)]
    pub(crate) fn with_copilot(copilot: CopilotBackend) -> Arc<Self> {
        Arc::new(Self {
            providers: vec![Provider::Copilot],
            role: None,
            profile: None,
            models: std::sync::RwLock::new(crate::models::Models::new()),
            copilot: Some(Shared::new(copilot)),
            copilot_source: None,
            shell_folders: None,
            bridge: None,
            accounts: Vec::new(),
            config: None,
        })
    }

    /// [`Self::with_copilot`], with a CLI that `source` starts now, and those it starts later.
    #[cfg(test)]
    async fn with_source(source: Arc<dyn CliSource>) -> Arc<Self> {
        let creds = source.credentials().await.unwrap();
        let first = source.start(creds).await.unwrap();
        let account = first.account().await.unwrap();
        let mut executor = Arc::into_inner(Self::with_copilot(first)).unwrap();
        executor.accounts = vec![(Provider::Copilot, account)];
        executor.copilot_source = Some(source);
        Arc::new(executor)
    }
}

#[async_trait]
impl Executor for SdkExecutor {
    fn providers(&self) -> Vec<Provider> {
        self.providers.clone()
    }

    fn notes(&self, task: &LlmTask, ctx: &TaskContext) -> Vec<String> {
        let Some(profile) = self.profile.as_ref().filter(|_| takes_skills(task, ctx)) else {
            return Vec::new();
        };
        // Skills it can't read fail the run itself, which says why.
        crate::workers::skills_left_out(profile, ctx.requester.as_ref())
            .unwrap_or_default()
            .iter()
            .map(|name| format!("runs without skill '{name}': it isn't shared with its requester"))
            .collect()
    }

    fn bridge_pid(&self) -> Option<u32> {
        self.bridge.as_ref()?.get().pid()
    }

    fn set_models(&self, models: crate::models::Models) {
        *self.models.write().unwrap() = models;
    }

    async fn list_models(&self, provider: Provider) -> Result<Vec<crate::models::Offered>> {
        match provider {
            Provider::Copilot => self.copilot_models().await,
            // Their SDKs take any model name they know: there is no list.
            Provider::Claude | Provider::Codex => Ok(Vec::new()),
        }
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
        self.execute_with_activity(task, ctx, None).await
    }

    async fn execute_with_activity(
        &self,
        task: &LlmTask,
        ctx: &TaskContext,
        activity: Option<&ActivityReporter>,
    ) -> Result<Ran> {
        if !self.providers.contains(&task.provider) {
            bail!("provider {} is not enabled on this agent", task.provider);
        }
        if !ctx.workspace.is_dir() {
            bail!("folder {} does not exist", ctx.workspace.display());
        }
        if ctx.review_files && (ctx.access != Access::ReadOnly || !ctx.mcp.is_empty()) {
            bail!("sign-off reviews can only read files in their review folder");
        }
        if !ctx.mcp.is_empty() && task.provider == Provider::Codex {
            bail!("Codex tasks can't use MCP servers here; use Copilot or Claude");
        }
        let mut task = if takes_skills(task, ctx) {
            let skills = match &self.profile {
                Some(profile) => crate::workers::instructions(profile, ctx.requester.as_ref())?,
                None => None,
            };
            with_skills(skills.as_deref(), with_role(self.role.as_deref(), task))
        } else {
            task.clone()
        };
        // The model it asked for, if this agent's owner allows it; else the default. The
        // same for the reasoning effort. A context window the owner doesn't allow runs on
        // the largest allowed, and the result says so.
        let choice = crate::models::choice(&self.models.read().unwrap(), task.provider);
        task.model = choice.pick(task.model.as_deref())?;
        task.effort = choice.pick_effort(task.effort.as_deref())?;
        let (window, refused) = choice.pick_context(task.context_window.as_deref())?;
        task.context_window = Some(window);
        // Images go only with a task a model runs, and only to a model that takes them (the
        // bridge checks it gives them to Claude and Codex).
        images::check_task(&task)?;
        if !task.images.is_empty() && task.provider == Provider::Copilot {
            let model = task.model.as_deref();
            let ask =
                |copilot: Arc<CopilotBackend>| async move { copilot.takes_images(model).await };
            self.on_copilot(self.ask_copilot(ask)).await?;
        }
        if task.exact_effort
            && let Some(effort) = &task.effort
        {
            crate::models::check_exact_effort(task.provider, task.model.as_deref(), None, effort)?;
        }
        // A built-in server's install must be there and whole before the task starts it: a Dev
        // Box server's is installed again if it is missing or broken (#886).
        for (name, server) in &ctx.mcp {
            if let Some(preset) = &server.preset {
                preset
                    .ready()
                    .await
                    .with_context(|| format!("MCP server '{name}' can't start"))?;
            }
        }
        if !ctx.mcp.is_empty() {
            // MCP results reach the model as external content: the rule always leads.
            let names: Vec<String> = ctx.mcp.keys().cloned().collect();
            let body = task
                .prompt
                .strip_prefix(crate::boundary::DIRECTIVE)
                .unwrap_or(&task.prompt)
                .to_owned();
            task.prompt = format!(
                "{}{}{body}",
                crate::boundary::DIRECTIVE,
                crate::mcp::prompt_note(&names)
            );
        }
        let task = &task;
        let (mut model, mut effort, mut context, mut usage) = (None, None, None, None);
        let run = async {
            let ran = match task.provider {
                Provider::Copilot => {
                    let run = self.run_on_copilot(task, ctx, &choice.allowed, activity);
                    self.on_copilot(run).await
                }
                Provider::Claude | Provider::Codex => {
                    let bridge = self.working_bridge().await?;
                    let _probed = activity.map(|activity| {
                        let bridge = bridge.clone();
                        activity.probed_by(move || {
                            let bridge = bridge.clone();
                            async move { bridge.answers().await }
                        })
                    });
                    bridge
                        .run_task(
                            task,
                            &ctx.workspace,
                            ctx.access,
                            &ctx.mcp,
                            ctx.review_files,
                            ctx.timing.as_ref(),
                            activity,
                        )
                        .await
                }
            }?;
            model = ran.model;
            effort = ran.effort;
            context = ran.context;
            usage = ran.usage;
            Ok(ran.output)
        };
        let (output, end) = changes::track_changes(&ctx.workspace, ctx.access, run).await?;
        let mut ran = Ran::new(output, model)
            .with_effort(effort)
            .with_context(crate::models::ContextUsed::with_refused(context, refused))
            .with_usage(usage);
        ran.answer_end = Some(end);
        Ok(ran)
    }
}

/// `task` with the agent's role put in front of the prompt, so the model acts in it.
pub fn with_role(role: Option<&str>, task: &LlmTask) -> LlmTask {
    let mut task = task.clone();
    if let Some(role) = role.map(str::trim).filter(|r| !r.is_empty()) {
        task.prompt = format!(
            "You are working as: {role}. Act in that role.\n\nTask:\n{}",
            task.prompt
        );
    }
    task
}

/// Whether `task` in `ctx` gets the agent's role and skills: not a question alone, nor a
/// sign-off review.
fn takes_skills(task: &LlmTask, ctx: &TaskContext) -> bool {
    !task.question_only && !ctx.review_files
}

/// `task` with `skills`, the text of the skills the agent follows in it, put in front of the
/// prompt.
fn with_skills(skills: Option<&str>, mut task: LlmTask) -> LlmTask {
    if let Some(skills) = skills {
        let instructions = crate::repo_skill::INSTRUCTIONS;
        let prompt = format!("{instructions}{skills}\n---\n{}", task.prompt);
        task.prompt = crate::boundary::guard(&prompt);
    }
    task
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Moves the clock past the silence that ends a run, once its model has fallen silent.
    pub(crate) async fn pass_the_silence_limit() {
        tokio::time::pause();
        tokio::time::sleep(activity::SILENCE_LIMIT + std::time::Duration::from_secs(1)).await;
        tokio::time::resume();
    }

    /// Has the machine sleep for `time`, and stay awake until its sessions were probed.
    pub(crate) async fn sleep_through(time: std::time::Duration) {
        tokio::time::pause();
        crate::awake::fake::sleep(time);
        tokio::time::sleep(crate::awake::TICK + std::time::Duration::from_secs(1)).await;
        tokio::time::resume();
    }

    /// A profile whose stored Copilot token `auth login` changes, and the fake CLIs it starts:
    /// each started one's token works, for the account octo@github.com.
    struct Renewed {
        token: Arc<std::sync::Mutex<&'static str>>,
        workspace: PathBuf,
        started: Arc<std::sync::Mutex<Vec<String>>>,
    }

    fn copilot_token(token: &str) -> CopilotCredentials {
        CopilotCredentials {
            token: token.to_owned(),
            host: "github.com".to_owned(),
            home: PathBuf::new(),
        }
    }

    #[async_trait]
    impl CliSource for Renewed {
        async fn credentials(&self) -> Result<CopilotCredentials> {
            Ok(copilot_token(*self.token.lock().unwrap()))
        }

        async fn gh_credentials(&self) -> Result<Option<CopilotCredentials>> {
            Ok(None)
        }

        async fn start(&self, creds: CopilotCredentials) -> Result<CopilotBackend> {
            self.started.lock().unwrap().push(creds.token.clone());
            let github = copilot::fake_cli::GitHub::default();
            let workspace = self.workspace.clone();
            let cli = copilot::fake_cli::FakeCli::signed_in(workspace, &creds.token, &github);
            Ok(cli.signed_in_with(creds, false).backend)
        }
    }

    /// #4476: a Copilot CLI keeps the token it started with. Once a run failed on that, the
    /// next one runs on another CLI if its profile signed in again meanwhile, as the same
    /// account, and else on the same CLI.
    #[tokio::test]
    async fn a_run_after_a_new_copilot_sign_in_uses_its_token_without_a_restart() {
        let workspace = tempfile::tempdir().unwrap();
        for account in ["octo@github.com", "other@github.com"] {
            let token = Arc::new(std::sync::Mutex::new("old"));
            let started = Arc::default();
            let cli =
                copilot::fake_cli::FakeCli::start(workspace.path().to_owned(), false, Vec::new())
                    .signed_in_with(copilot_token("old"), true);
            let mut executor = SdkExecutor::with_copilot(cli.backend);
            let sdk = Arc::get_mut(&mut executor).unwrap();
            sdk.accounts = vec![(Provider::Copilot, account.to_owned())];
            sdk.copilot_source = Some(Arc::new(Renewed {
                token: token.clone(),
                workspace: workspace.path().to_owned(),
                started: Arc::clone(&started),
            }));
            let task = LlmTask::new(Provider::Copilot, "fix it");
            let ctx = TaskContext::new(Access::ReadOnly, workspace.path());
            let run = async || match executor.execute(&task, &ctx).await {
                Ok(ran) => ran.output,
                Err(error) => format!("{error:#}"),
            };
            for _ in 0..2 {
                let error = run().await;
                assert!(
                    crate::model_refusals::sign_in_failed(Provider::Copilot, &error, None, false),
                    "{error}"
                );
            }
            assert!(started.lock().unwrap().is_empty(), "the same token");

            *token.lock().unwrap() = "new";
            if account == "other@github.com" {
                let error = run().await;
                assert!(error.contains("restart the agent to use it"), "{error}");
                continue;
            }
            assert_eq!(run().await, "done");
            assert_eq!(run().await, "done");
            assert_eq!(*started.lock().unwrap(), ["new"], "one other CLI");
        }
    }

    /// #4360: once a provider's process stopped answering, the runs after it share one other,
    /// tried again while the network isn't back, and the runs on it keep it.
    #[tokio::test(start_paused = true)]
    async fn a_frozen_provider_process_is_replaced_once_for_the_runs_after_it() {
        use std::cell::Cell;
        let shared = Shared::new(Cell::new(false));
        let started = Cell::new(0);
        let start = || async {
            started.set(started.get() + 1);
            if started.get() == 1 {
                bail!("the network isn't back");
            }
            Ok(Cell::new(false))
        };
        let first = shared.working(Cell::get, start).await.unwrap();
        assert_eq!(started.get(), 0);
        first.set(true);
        let (one, other) = tokio::join!(
            shared.working(Cell::get, start),
            shared.working(Cell::get, start)
        );
        let (one, other) = (one.unwrap(), other.unwrap());
        assert_eq!(started.get(), 2);
        assert!(Arc::ptr_eq(&one, &other) && !Arc::ptr_eq(&one, &first));
        assert!(Arc::ptr_eq(&one, &shared.get()));
    }

    #[test]
    fn titles_end_at_a_sentence_or_a_word_never_mid_word() {
        assert_eq!(
            title_of("Fix the login redirect. It loops forever when the cookie is missing."),
            "Fix the login redirect"
        );
        assert_eq!(
            title_of("Use e.g. a retry loop around the flaky network call. Then log it."),
            "Use e.g. a retry loop around the flaky network call"
        );
        let words = "word ".repeat(30);
        let long = title_of(&words);
        assert_eq!(long.chars().count(), 95);
        assert!(long.ends_with("word…"));
        let one = "x".repeat(150);
        assert_eq!(title_of(&one), format!("{}…", "x".repeat(99)));
        let early = format!("{} {}", "a".repeat(10), "b".repeat(140));
        assert_eq!(title_of(&early), format!("{}…", &early[..99]));
        assert_eq!(title_of("  Add a flag  \nmore"), "Add a flag");
        assert_eq!(title_of(""), "");
    }

    #[test]
    fn model_names_keep_only_what_model_names_use() {
        assert_eq!(clean_model(" claude-sonnet-5.5 "), "claude-sonnet-5.5");
        assert_eq!(
            clean_model("gpt-5.5, claude-opus-5.5"),
            "gpt-5.5, claude-opus-5.5"
        );
        assert_eq!(
            clean_model("x`](https://evil)\n<b>**y**</b>"),
            "x(https://evil)by/b"
        );
        assert_eq!(clean_model(&"m".repeat(300)).len(), 100);
        assert_eq!(Ran::new("out", Some("`".into())).model, None);
    }

    #[test]
    fn usage_keeps_only_what_providers_report_and_adds_up_runs() {
        let bridge = serde_json::json!({
            "input_tokens": 12_345, "cached_input_tokens": 10_000, "output_tokens": 678,
            "cost_usd": 0.0123, "premium_requests": -1, "surprise": "ignored"
        });
        let claude = Usage::from_json(&bridge).unwrap();
        assert_eq!(claude.premium_requests, None, "a negative amount isn't one");
        assert_eq!(
            claude.describe(),
            "12,345 tokens in (10,000 cached), 678 tokens out, $0.0123"
        );
        // A provider that reports nothing (or nothing usable) gives no usage, not zero.
        for nothing in [
            serde_json::json!({}),
            serde_json::json!(null),
            serde_json::json!({ "input_tokens": "many", "output_tokens": -3, "cost_usd": "1" }),
        ] {
            assert_eq!(Usage::from_json(&nothing), None, "{nothing}");
        }
        assert_eq!(
            Ran::new("out", None)
                .with_usage(Some(Usage::default()))
                .usage,
            None
        );

        let copilot = Usage {
            input_tokens: Some(1_000),
            output_tokens: Some(22),
            premium_requests: Some(1.0),
            ..Usage::default()
        };
        assert_eq!(
            copilot.describe(),
            "1,000 tokens in, 22 tokens out, 1 premium request"
        );
        // Each figure adds up where any run reports it, and stays out where none does.
        let total = Usage::sum([&copilot, &claude, &copilot]).unwrap();
        assert_eq!(total.input_tokens, Some(14_345));
        assert_eq!(total.cached_input_tokens, Some(10_000));
        assert_eq!(total.output_tokens, Some(722));
        assert_eq!(total.premium_requests, Some(2.0));
        assert_eq!(total.cost_usd, Some(0.0123));
        assert_eq!(Usage::sum([]), None);
        let premium = Usage {
            premium_requests: Some(0.33 + 1.0),
            cost_usd: Some(12.5),
            ..Usage::default()
        };
        assert_eq!(premium.describe(), "1.33 premium requests, $12.50");
        // On the wire, what isn't reported isn't sent.
        assert_eq!(
            serde_json::to_string(&copilot).unwrap(),
            r#"{"input_tokens":1000,"output_tokens":22,"premium_requests":1.0}"#
        );
    }

    #[test]
    fn a_tasks_usage_records_the_context_window_and_tier_it_ran_on() {
        // As a bridge or a Copilot session reports it, so cost reports can tell runs on
        // larger windows apart.
        let long = Usage::from_json(&serde_json::json!({
            "input_tokens": 10, "context_window": 1_000_000, "context_tier": "long_context"
        }))
        .unwrap();
        assert_eq!(
            long.describe(),
            "10 tokens in, 1,000,000-token context window (long_context)"
        );
        assert_eq!(
            serde_json::to_string(&long).unwrap(),
            r#"{"input_tokens":10,"context_window":1000000,"context_tier":"long_context"}"#
        );
        // Runs added up keep the largest window, with its tier.
        let normal = Usage {
            output_tokens: Some(5),
            context_window: Some(200_000),
            context_tier: Some("default".into()),
            ..Usage::default()
        };
        let total = Usage::sum([&normal, &long, &normal]).unwrap();
        assert_eq!(
            (total.context_window, total.context_tier.as_deref()),
            (Some(1_000_000), Some("long_context"))
        );
        // A tier alone is kept; a window or tier that makes no sense isn't.
        let tier = Usage::from_json(&serde_json::json!({ "context_tier": "long_context" }));
        assert_eq!(tier.unwrap().describe(), "long_context context tier");
        let nonsense = serde_json::json!({ "context_window": 0, "context_tier": "<b>" });
        assert_eq!(Usage::from_json(&nonsense), None);
    }

    #[test]
    fn role_guides_the_prompt() {
        let task = LlmTask::new(Provider::Copilot, "Review src/lib.rs").in_share("repo");
        let guided = with_role(Some("security reviewer"), &task);
        assert!(
            guided
                .prompt
                .starts_with("You are working as: security reviewer.")
        );
        assert!(guided.prompt.ends_with("Task:\nReview src/lib.rs"));
        assert_eq!(guided.share.as_deref(), Some("repo"));
        assert_eq!(with_role(None, &task), task);
        assert_eq!(with_role(Some("  "), &task), task);
    }

    #[tokio::test]
    async fn a_task_whose_devbox_server_cant_be_made_ready_never_reaches_the_model() {
        use crate::mcp_preset::McpPreset;
        let dir = tempfile::tempdir().unwrap();
        let fake = copilot::fake_cli::FakeCli::start(dir.path().to_path_buf(), false, Vec::new());
        let (executor, sent) = fake.executor();
        let mut ctx = TaskContext::new(Access::ReadOnly, dir.path());
        let mut devbox = McpPreset::devbox(None).unwrap().server(&[]).unwrap();
        // Its version changed by hand to one that can't be installed: no install is touched.
        devbox.preset = Some(McpPreset::DevBox {
            version: "latest".into(),
        });
        ctx.mcp.insert("devbox".into(), devbox);
        let task = LlmTask::new(Provider::Copilot, "Start my dev box");
        let err = format!("{:#}", executor.execute(&task, &ctx).await.unwrap_err());
        assert!(
            err.contains("MCP server 'devbox' can't start: --version \"latest\" isn't an exact"),
            "{err}"
        );
        assert!(sent.lock().unwrap().is_empty(), "the model got no message");
    }
}
