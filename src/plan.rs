//! Squads and plans. A boss groups peers into squads and runs plans: steps that
//! run on a peer or on any member of a squad, in dependency order and in parallel
//! where possible. Each step gets the results of the steps it depends on, and steps
//! whose prerequisites failed are skipped.
//!
//! Plan text, one setting, claim or step per line (`//` starts a comment):
//!
//! ```text
//! model: claude-sonnet-5.5
//! effort: medium
//! claim: C-1 The parser handles empty input
//! api @alice:repo Summarize the public API of src/agent.rs
//! fix after api @bob:app verify=test attempts=3 claims=C-1 Make the parser accept empty input
//! review after fix #qa:app apply=fix verify=test claims=C-1 Check the fix independently
//! signoff after review approve @carol claims=C-1 Approve the change for release
//! ```
//!
//! `@peer` runs on that peer and `#squad` on the least busy online member of the
//! squad; `:folder` picks a folder the peer shares with you (default: its data
//! folder) and `using <provider>` a provider (default: copilot). Options before the
//! prompt: `verify=a,b` asks the peer's runtime to run those owner-defined checks
//! after the model (as signed evidence), `attempts=N` retries with the failures,
//! `claims=C-1` says which claims the step proves, `apply=step` applies that
//! prerequisite's commit first, `mcp=a,b` lets the model use those MCP servers
//! of the folder and `agent=name` makes the step act as that agent (its
//! instructions first, its skills and MCP servers added to the step's). Repeating
//! an option that takes a list adds to it (`skill=a skill=b` is `skill=a,b`); the
//! others are given once. `approve @person` (or `@me`) asks a
//! team member to sign off instead of running a model. See [`crate::runs`] for the
//! verdicts.
//! `model:`, `effort:` and `context:` set defaults for the steps a model runs. Each step's
//! `model=`, `effort=` or `context=max|default` wins, and `model:` needs all model steps to
//! use one provider. Among a step's `context=` items, `max` and `default` name its context
//! window (see [`crate::models::CONTEXTS`]); every other item names a knowledge topic.
//!
//! With a tracker linked (see [`crate::tracker`]), each run is tracked as a GitHub
//! issue and each step as a sub-issue: `track: #12` works on issue 12, `track: <title>`
//! names a new issue and `track: off` leaves the run untracked; `issue=#15` makes a
//! step work on an existing issue. `track: ado:acme/shop#12` works on work item 12 of an
//! Azure DevOps project's Azure Boards instead: each step gets a Task under it.
//!
//! `kind: bug|feature|enhancement|docs|task` says what kind of work the plan is, and
//! `about: <summary>` (with the lines indented under it) describes it in Markdown: the
//! issues its tracked run makes get the kind's type and label, and the run's issue the
//! description.
//!
//! `checks: local|ci|auto` says where steps whose work goes to a pull request step run the
//! checks their folder's pull request CI also runs (see [`crate::profile::PlanChecks`]).
//!
//! `priority: urgent|high|normal|low` says how much the plan's work matters (normal without
//! it): where its work waits for room, the boss starts the higher first (see [`priority`]).
//!
//! `supersedes: #N, owner/repo#N` names the pull requests the plan takes over (#2529): the
//! plan waits for none of them, even where its folders' conventions wait on overlapping work.
//!
//! A repository keeps its plan conventions with its code (see [`conventions`]): the plan
//! drafter applies them to the plans it drafts for the repository's folders, the plan check
//! warns where a plan departs from them, and the boss gives its folders' pull request steps
//! the labels they name (`pr_labels:`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use crate::agent::{Agent, Delivered, PeerInfo};
use crate::evidence::Evidence;
use crate::knowledge::{KnowledgeBase, check_topics, union_labels, with_mark};
use crate::llm::{LlmTask, Provider};
use crate::protocol::{ControlState, Origin, Progress};
use crate::skills::Skills;
use crate::trust::TrustStore;
use crate::workiq::content::{Audience, Source, UNLABELED};
use crate::workiq::context::{ClientWork, GROUNDING_FALLBACK_NOTE, WorkContext};
use crate::workiq::notice::Notifier;

mod absences;
pub mod agent_picks;
mod answers;
mod away;
pub(crate) mod boss_hub;
mod checking;
mod controls;
pub mod conventions;
mod devbox_waits;
mod escalation;
mod estimate;
mod fan_in;
mod finished_runs;
mod forecast;
mod holder_waits;
mod left_work;
mod live_squads;
mod m365;
mod managed;
pub mod merge_queue;
mod merges;
mod network;
mod os_runs;
mod own_peer;
mod owner_merge;
mod parsing;
mod peer_approvals;
mod peer_reviews;
mod placement;
pub mod priority;
mod prompts;
mod pull_requests;
mod release_bump;
pub mod releases;
mod remakes;
mod restarts;
pub mod retry_now;
mod review_fixes;
mod review_wait;
mod rework;
pub mod role_times;
mod round_moves;
mod routing;
mod running;
mod saved_squads;
mod sharing;
mod step_clock;
pub(crate) mod superseded;
#[cfg(test)]
pub(crate) mod testing;
mod upgrade_rounds;
pub mod waits;

pub(crate) use answers::not_done_line;
pub(crate) use away::squad_of;
pub use checking::{Edit, Fix, Problem, preflight, pull_request_refusal};
pub(crate) use checking::{
    WAITS_FOR_HOLDER, admits_step, awaits_offline_peer, browser_files_changed, preflight_for,
    preflight_placed, preflight_resumed, preflight_resumed_untimed, preflight_untimed,
    unjudged_schedule, work_folders, work_repo, work_repos,
};
pub(crate) use controls::cancellation_text;
pub use controls::{
    HandledReviews, HoldTold, MoveAfter, MoveAsk, Moves, OwnerMergeApproval, Pause, Paused,
    PlanAction, PlanNow, RunCancellation, RunHolds, RunMoves, RunPauses, SettledWait, StepMoved,
    StepStopped, control_reason, freeze_merges, move_refusal, parse_move_target, plan_actions,
};
pub(crate) use escalation::Escalations;
pub use escalation::{Escalation, StepModel};
pub use estimate::{Estimate, StepEstimate, estimate};
pub(crate) use fan_in::{applied, unquote as unquote_git_path};
pub(crate) use finished_runs::shipped_by;
pub use finished_runs::{RunWork, base_patch, run_pull_request, run_work};
pub(crate) use holder_waits::{gave_up_on_holder, holds_branch};
pub use left_work::KeptPatch;
pub(crate) use left_work::{folder_of, refusal as patch_refusal};
pub use m365::{result_labels, with_actual_labels, with_result_labels};
pub use managed::hand_refusal;
pub use own_peer::{NoOwnPeer, own_member};
pub use parsing::{FORMAT, MAX_ABOUT, issue_number, parse_reviewers, timeout_text};
use parsing::{add_workiq, union};
pub(crate) use parsing::{
    continuation_after, is_option, parse_timeout, parse_tracker, split_tracker_host, step_text_at,
    valid_tracker_repo, with_agent, without_expect,
};
pub use placement::{Choice, choose_peer, model_wait};
pub(crate) use placement::{off_machine, pause_wait};
pub use priority::{
    Line, Move, Order, Place, Priority, RunOrder, move_queued_step, move_waiting_plan,
    with_priority,
};
#[cfg(test)]
pub(crate) use prompts::checks_note;
pub(crate) use prompts::cut_text;
pub use prompts::{
    Earlier, IssueText, NOT_DONE_NOTE, issue_section, step_prompt, step_prompt_with,
};
pub(crate) use pull_requests::{
    applies, delegable, pr_ask, pr_branch_sources, pr_sources, with_round_provider,
};
pub use release_bump::ReleaseBump;
pub use releases::AgentRelease;
pub(crate) use restarts::tasks_at_peers;
pub use restarts::{
    ClockJournal, ClocksFn, RESTART_RESEND_WINDOW, RestartFn, RestartNotes, StepRestart,
};
pub use retry_now::{CutWork, GoesOn, How, NotEligible, Retried, Retries, RunRetries};
pub use review_fixes::FIX_ROUNDS;
pub(crate) use review_fixes::{changes_nothing, findings, reports_only};
pub(crate) use rework::applied_only;
pub use rework::{Found, Rework};
pub(crate) use routing::check_resume_members;
pub use routing::{made_by, movable, squad_choice, squad_choice_with, squad_member};
#[cfg(test)]
pub(crate) use running::pr_task_issues;
pub(crate) use running::unstarted_text;
pub use running::{Handoff, ReadyRun, ReviewRound, execute, run_plan, run_plan_with, start};
pub(crate) use running::{on_heap, run_plan_reporting};
pub(crate) use saved_squads::SavedSquads;
pub use step_clock::{KeptClock, TimedOut};
pub use waits::{Overlap, Wait, WaitOn};

#[cfg(doc)]
use routing::rejoin;

/// Longest prerequisite result passed on to a dependent step.
pub(crate) const MAX_DEP_CHARS: usize = 8_000;
/// Longest prerequisite task passed on with its result.
const MAX_DEP_TASK_CHARS: usize = 1_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Squad {
    pub name: String,
    /// Allowlist names of the peers in the squad.
    pub members: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SquadStore {
    #[serde(default)]
    pub squads: Vec<Squad>,
}

impl SquadStore {
    pub fn load(path: &Path) -> Result<Self> {
        Ok(Self::read(path)?.unwrap_or_default())
    }

    /// The squads saved at `path`; None when there is no such file.
    pub fn read(path: &Path) -> Result<Option<Self>> {
        Ok(SavedSquads::read(path)?.map(|saved| saved.squads))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        crate::store::write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }

    /// Changes the saved squads from the command line, under their file's lock (#4420). Where
    /// there is no file, one it makes is marked as new, so that a running agent keeps the squads
    /// it uses too (see [`SavedSquads::made`]), except those removed here since. One that can't
    /// be read is left as it is, with an error. Returns the result and the squads as saved.
    pub fn update<T>(
        path: &Path,
        change: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<(T, Self)> {
        let missing = || SavedSquads {
            squads: Self::default(),
            made: Some(uuid::Uuid::new_v4().to_string()),
            removed: Vec::new(),
        };
        let (out, saved) =
            SavedSquads::update(path, missing, |saved| saved.change_noting_removed(change))?;
        Ok((out, saved.squads))
    }

    /// Whether `name` may name a new squad: a valid name, and not the built-in `any`.
    pub fn check_name(name: &str) -> Result<()> {
        if !crate::profile::name_ok(name) {
            bail!("squad names use letters, digits, '-', '_' or '.' (got {name:?})");
        }
        if name == ANY_SQUAD {
            bail!("{ANY_SQUAD} is built in: every peer on your allowlist");
        }
        Ok(())
    }

    /// Creates or replaces squad `name`.
    pub fn set(&mut self, name: &str, members: Vec<String>) -> Result<()> {
        Self::check_name(name)?;
        if members.is_empty() {
            bail!("a squad needs at least one member");
        }
        for member in &members {
            if !crate::profile::name_ok(member) {
                bail!(
                    "{member:?} isn't a peer's name: peer names use letters, digits, '-', '_' or '.'"
                );
            }
        }
        let mut members = members;
        members.sort();
        members.dedup();
        self.squads.retain(|s| s.name != name);
        self.squads.push(Squad {
            name: name.to_owned(),
            members,
        });
        self.squads.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.squads.len();
        self.squads.retain(|s| s.name != name);
        self.squads.len() != before
    }

    /// Takes `member` out of every squad; a squad left without members is removed.
    /// Returns the squads it was in.
    pub fn remove_member(&mut self, member: &str) -> Vec<String> {
        let mut left = Vec::new();
        for squad in &mut self.squads {
            if squad.members.iter().any(|m| m == member) {
                squad.members.retain(|m| m != member);
                left.push(squad.name.clone());
            }
        }
        self.squads.retain(|s| !s.members.is_empty());
        left
    }

    pub fn get(&self, name: &str) -> Option<&Squad> {
        self.squads.iter().find(|s| s.name == name)
    }

    /// Whether `#name` is the built-in `#any`: a squad saved as `any` before it was built
    /// in hides it.
    pub fn is_any(&self, name: &str) -> bool {
        name == ANY_SQUAD && self.get(name).is_none()
    }

    /// The connected peers among squad `name`'s members: all of `peers` for `#any`
    /// (only allowlisted peers connect). None when there is no such squad.
    pub fn online<'a>(&self, name: &str, peers: &'a [PeerInfo]) -> Option<Vec<&'a PeerInfo>> {
        if self.is_any(name) {
            return Some(peers.iter().collect());
        }
        let squad = self.get(name)?;
        Some(
            peers
                .iter()
                .filter(|p| squad.members.contains(&p.name))
                .collect(),
        )
    }
}

/// The built-in squad `#any`: every peer on the allowlist.
pub const ANY_SQUAD: &str = "any";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Target {
    Peer(String),
    Squad(String),
    /// `@workiq`: the plan's own agent asks Work IQ; nothing is sent to a peer.
    Workiq,
}

/// The name `@workiq` steps are written with; no peer can be given tasks under it.
pub const WORKIQ_TARGET: &str = "workiq";

/// The longest Work IQ agent id `agent=` takes on a `@workiq` step.
const MAX_WORKIQ_AGENT_ID: usize = 200;

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Target::Peer(name) => write!(f, "@{name}"),
            Target::Squad(name) => write!(f, "#{name}"),
            Target::Workiq => write!(f, "@{WORKIQ_TARGET}"),
        }
    }
}

/// Whether `id` is a Work IQ agent id: letters, digits and `-`, `_`, `.`, `:`, `@`.
pub(crate) fn valid_workiq_agent_id(id: &str) -> bool {
    !id.is_empty()
        && id.chars().count() <= MAX_WORKIQ_AGENT_ID
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '@'))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    pub after: Vec<String>,
    pub target: Target,
    pub share: Option<String>,
    pub provider: Provider,
    pub prompt: String,
    /// The step's own words, kept when skills and knowledge are put in front of
    /// `prompt`; empty until then.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief: String,
    /// Owner-defined checks the peer's runtime runs after the model (`verify=a,b`).
    #[serde(default)]
    pub checks: Vec<String>,
    /// Of its checks, those that run even on a change that touches none of the files they
    /// check, which a worker otherwise signs as not affected without running them (`force=a,b`,
    /// #2884): each is in [`Step::checks`] too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub force: Vec<String>,
    /// Model attempts while checks fail or required work is missing (`attempts=N`).
    #[serde(default)]
    pub attempts: Option<u32>,
    /// Claims this step provides evidence for (`claims=C-1,C-2`).
    #[serde(default)]
    pub claims: Vec<String>,
    /// The prerequisites whose commits (patches) it starts from (`apply=step`, or
    /// `apply=a,b` for several, in order): the first's is applied, and the others' are merged
    /// onto it in that order (a fan-in, #2309). Saved as one step's name, as before fan-ins, or
    /// a list of several.
    #[serde(default, with = "applied")]
    pub apply: Vec<String>,
    /// A team member's sign-off instead of an LLM task (`approve @person`).
    #[serde(default)]
    pub approve: bool,
    /// Keep this sign-off or this pull request step's declined comments for a person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delegate_off: bool,
    /// Knowledge base topics put in the prompt (`context=a,b` or `context=all`).
    #[serde(default)]
    pub context: Vec<String>,
    /// Knowledge base topic the step's verified result is saved as (`save=topic`).
    #[serde(default)]
    pub save: Option<String>,
    /// Skills (instructions) put in the prompt (`skill=a,b`).
    #[serde(default)]
    pub skills: Vec<String>,
    /// Where each skill is in the prompt once they are put there (see [`Plan::prepare`]), so
    /// the worker can put its folder's repository skill of the same name in its place.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skill_sections: Vec<crate::skills::SkillSection>,
    /// The owner's knowledge its prompt carries once it is put there (see [`Plan::prepare`]):
    /// each `context=` topic and profile skill with its sharing scope and where its section
    /// is, so the step's send leaves out of a peer's prompt what its scope keeps from it, and
    /// the private ones it names, which no step's prompt has (see
    /// [`crate::knowledge::scope`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<crate::knowledge::scope::Part>,
    /// MCP servers of the peer's folder the model may use (`mcp=a,b`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
    /// The agent the step acts as (`agent=name`): its instructions come first, and
    /// its skills and MCP servers with it (see [`crate::skills`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// A team step (`team @lead`): the lead's agent runs its folder's team plan for it,
    /// whose own team steps may hand it down this many levels in all (`levels=N`,
    /// default 1: the lead's team does it). See [`crate::team`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<u32>,
    /// The longest the step's task may run, in seconds (`timeout=30m`); then it is
    /// cancelled, on every level below too. Only the time its task runs counts, not the time
    /// it waits at its member before it starts (#1629), nor the time its checks run after its
    /// model (#2004).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// The existing issue the step works on (`issue=#15` or `issue=owner/repo#15`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<NamedIssue>,
    /// Set when the step gets Microsoft 365 (Work IQ) content: the union of its sensitivity
    /// labels (empty: not known). A marked `context=` topic sets it, so will the `workiq=`
    /// option and `@workiq` steps, and [`Plan::marked`] passes it on to the steps after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub m365: Option<Vec<String>>,
    /// Microsoft 365 sources the step's agent searches through Work IQ before the task is
    /// sent (`workiq=all` or `workiq=email,files`, see [`WORKIQ_SOURCES`]); the results
    /// go in front of its task.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workiq: Vec<String>,
    /// The model the step's task runs on (`model=name`; with `agent=`, the agent's, if it
    /// names one): the peer refuses it if its owner doesn't allow it (see
    /// [`crate::models`]). None: the peer's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The reasoning effort its task works at (`effort=max`, see
    /// [`crate::models::EFFORTS`]). None: the peer's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The context window its task runs on (`context=max` or `context=default`, see
    /// [`crate::models::CONTEXTS`]): among `context=`'s items these two name it, every
    /// other item a knowledge topic. None: the peer's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<String>,
    /// A pull request step (`pr @peer:folder` or `pr #squad:folder`): the agent that
    /// committed the branch opens its pull request and follows it until it is merged.
    /// See [`crate::pulls`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pr: bool,
    /// Change a peer's availability without sending it a task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability: Option<AvailabilityStep>,
    /// Who a pull request step asks to review (`reviewers=me,carol,octocat`): `me` is this
    /// profile's GitHub account, an allowlisted peer is the account the allowlist has for
    /// it, an email is an Azure DevOps user, asked on Azure Repos as an optional reviewer, or a
    /// required one with [`crate::pulls::REQUIRED_REVIEWER`] after it (`ada@example.com!`), any
    /// other name is a GitHub login; a `#squad` asks its members that review pull
    /// requests (#1127). Empty (`reviewers=none`): no one. None: those
    /// who signed off before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewers: Option<Vec<String>>,
    /// Who a pull request step asks for the approvals it lacks (`approvers=auto|ask|people|
    /// none`, #1128): None is `auto` where peers offer to approve, else `people`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvers: Option<crate::pulls::peer_approve::Approvers>,
    /// Leave conflicts with the base branch for people to resolve (`update=off`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub update_off: bool,
    /// Leave pull request review comments for people to address (`comments=off`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub comments_off: bool,
    /// Leave failed required checks for people to fix (`ci=off`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ci_off: bool,
    /// Don't tell code owners that this pull request needs their approval (`tell=off`, #4783),
    /// whatever the owner set for its repository (see [`crate::approval_messages`]). The boss
    /// reads it: a plan can only turn the message off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tell_off: bool,
    /// Open the pull request as a draft (`draft=on`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draft: bool,
    /// The labels a pull request step adds to the pull request it opens (`labels=windows`), so
    /// that a workflow that runs on a label runs before the merge. The plan conventions of its
    /// folder's repository add theirs (`pr_labels:`, see [`conventions::Linked::pr_labels`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// Leave merging this pull request to the owner (`merge=owner`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge_owner: bool,
    /// Start with this pull request's merge held until its owner releases it (`merge=hold`,
    /// #1125).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge_hold: bool,
    /// How many times a sign-off's approver may ask for changes (`changes=N`, at most
    /// [`MAX_CHANGE_ROUNDS`]; 0: they only approve or reject): the work it is on is done
    /// again with their note, then they are asked again. None: [`DEFAULT_CHANGE_ROUNDS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<u32>,
    /// The work it starts from (`base=RUN:STEP`): the commit step STEP of evidence run RUN
    /// made, merged or not, applied in its worktree first (see [`base_patch`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Where a step pinned to a peer goes when it can't start there (`@peer:folder or
    /// #squad`, with `move-after=N`): see [`Fallback`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Fallback>,
    /// How a step pinned to a peer without a fallback squad treats its peer staying away
    /// (`pin=strict`, `move-after=N`, #1943), and whether it runs only on the owner's own peer
    /// (`pin=own`, #3053): see [`Pin`].
    #[serde(default, skip_serializing_if = "Pin::is_default")]
    pub pin: Pin,
    /// The operating systems its runs need (`os=linux`, `os=linux,windows`, #2332), as peers
    /// report them (see [`os_runs::SYSTEMS`]): the plan check warns when no peer it may run on
    /// runs one. It doesn't change where the step runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub os: Vec<String>,
    /// Its task only reads (`access=read`): its member runs its model read-only in the
    /// folder, whatever access you have there, with read tools only, no shell and no writes
    /// (see [`crate::llm::LlmTask::read_only`]). Only members from
    /// [`crate::llm::READ_ONLY_SINCE`] run it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    /// The pattern its model's whole answer must match (`expect=*done*`, #4569), else the step
    /// fails and isn't tried again: plain text with `*` wildcards, letter case ignored. The boss
    /// that runs the plan judges it (see [`answers`]); its task never says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<String>,
}

/// A step pinned to a peer with no fallback squad of its own (#1943): while its peer is away
/// (not connected, paused, on standby or asleep) it waits `move_after` minutes (default
/// [`DEFAULT_MOVE_AFTER`]), then moves to its folder's squad, unless it is `strict`
/// (`pin=strict`), when it waits for its peer as before.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strict: bool,
    /// Only while the peer is the owner's own, on a company-managed machine (`pin=own`, #3053):
    /// strict too. See [`own_peer`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
    /// With `own`, only while the peer is in this squad too (`pin=own:devboxes`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub squad: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_after: Option<u64>,
}

impl Pin {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// How long a pinned step with a fallback waits on its peer before it moves, unless it says
/// (`move-after=`), in minutes.
pub const DEFAULT_MOVE_AFTER: u64 = 10;
/// The longest `move-after=` a step may have, in minutes (a day).
pub const MAX_MOVE_AFTER: u64 = 24 * 60;

/// A pinned step's fallback (`@peer:folder or #squad move-after=N`): while its peer isn't
/// connected it goes to the squad at once; while it waits there for a free slot, or for the
/// peer to resume, it moves to the squad after `move_after` minutes (default
/// [`DEFAULT_MOVE_AFTER`]), as a held-back squad step moves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fallback {
    pub squad: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_after: Option<u64>,
}

impl Fallback {
    /// How many minutes the step waits on its peer before it moves.
    pub fn minutes(&self) -> u64 {
        self.move_after.unwrap_or(DEFAULT_MOVE_AFTER)
    }

    /// How long the step waits on its peer before it moves, with minutes of `minute`.
    fn wait(&self, minute: Duration) -> Duration {
        minute * u32::try_from(self.minutes()).unwrap_or(u32::MAX)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailabilityStep {
    pub state: ControlState,
    pub now: bool,
}

impl AvailabilityStep {
    pub(crate) fn keyword(self) -> &'static str {
        match self.state {
            ControlState::Online => "online",
            ControlState::Paused => "pause",
            ControlState::Offline => "offline",
        }
    }
}

/// How many times a sign-off's approver may ask for changes unless it says (`changes=`).
pub const DEFAULT_CHANGE_ROUNDS: u32 = 2;
/// The most rounds of changes a sign-off allows.
pub const MAX_CHANGE_ROUNDS: u32 = 5;

/// The most reviewers a pull request step names.
pub const MAX_REVIEWERS: usize = 10;

/// The most labels a pull request step adds, and plan conventions give (`pr_labels:`).
pub const MAX_LABELS: usize = 10;

/// The longest label name GitHub takes.
const MAX_LABEL_CHARS: usize = 50;

/// Whether `name` can be a label a pull request step adds (see [`Step::labels`]): at most 50
/// characters, as GitHub takes them, with no comma (a list separates names with them), no
/// control character, and no space at either end.
pub fn label_ok(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_LABEL_CHARS
        && name.trim() == name
        && !name.chars().any(|c| c == ',' || c.is_control())
}

pub use crate::workiq::context::WORKIQ_SOURCES;

/// The Work IQ strategy and capability names for `workiq=`-style `sources` (see
/// [`Step::workiq_request`]); `None` for no sources.
pub fn workiq_request_for(sources: &[String]) -> Option<(&'static str, Vec<&'static str>)> {
    if sources.is_empty() {
        return None;
    }
    if sources.iter().any(|s| s == "all") {
        return Some(("copilot", Vec::new()));
    }
    let capabilities: Vec<&'static str> = WORKIQ_SOURCES
        .iter()
        .filter(|(name, _)| sources.iter().any(|s| s == name))
        .map(|(_, capability)| *capability)
        .collect();
    let strategy = if sources.iter().any(|s| s == "connectors") {
        "copilot"
    } else {
        "grounding"
    };
    Some((strategy, capabilities))
}

/// The sources of a `workiq=` value (also `kb import workiq --from`): `all`, or names from
/// [`WORKIQ_SOURCES`], with the same refusals as in a plan.
pub fn parse_workiq_sources(value: &str) -> Result<Vec<String>> {
    let mut list = Vec::new();
    add_workiq(&mut list, value)?;
    Ok(list)
}

/// The longest search text sent to Work IQ, in characters.
pub const WORKIQ_QUERY_CHARS: usize = 1000;

impl Step {
    /// Whether this step sends a model task.
    pub(crate) fn runs_model(&self) -> bool {
        !self.approve
            && !self.pr
            && self.team.is_none()
            && self.availability.is_none()
            && !self.is_workiq()
    }

    /// The attempts its task makes: those its `attempts=` names, else a fan-in's default
    /// (#2974). None: one.
    pub(crate) fn task_attempts(&self) -> Option<u32> {
        fan_in::attempts(self)
    }

    /// Whether this is a `@workiq` step.
    pub fn is_workiq(&self) -> bool {
        self.target == Target::Workiq
    }

    /// Whether this is a model step that reviews the work (#2490): its name is `review`, or
    /// starts or ends with it (`review-a`, `code-review`), or its own text starts with the
    /// word "Review".
    pub(crate) fn is_review(&self) -> bool {
        let id = self.id.to_ascii_lowercase();
        let named = ["review", "reviews"].iter().any(|word| {
            id == *word
                || ['-', '_', '.'].iter().any(|sep| {
                    id.starts_with(&format!("{word}{sep}")) || id.ends_with(&format!("{sep}{word}"))
                })
        });
        let said = self
            .own_text()
            .split_whitespace()
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("review"));
        self.runs_model() && (named || said)
    }

    /// The availability step as plan text, including its target and dependencies.
    pub(crate) fn availability_line(&self) -> Option<String> {
        let action = self.availability?;
        let after = if self.after.is_empty() {
            String::new()
        } else {
            format!(" after {}", self.after.join(","))
        };
        let now = if action.now { " now" } else { "" };
        Some(format!(
            "{}{after} {} {}{now}",
            self.id,
            action.keyword(),
            self.target
        ))
    }

    /// For a `@workiq apply=STEP` step: STEP, whose proposed Microsoft 365 changes it makes
    /// once its owner signed them off (see [`crate::workiq::changes`]).
    pub fn applies_changes(&self) -> Option<&str> {
        self.apply
            .first()
            .map(String::as_str)
            .filter(|_| self.is_workiq())
    }

    /// Whether it applies the work of several earlier steps (`apply=a,b`): a fan-in, which
    /// merges the others' work onto the first's (#2309).
    pub fn fans_in(&self) -> bool {
        self.apply.len() > 1
    }

    /// Whether the step's own output or results are Microsoft 365 content whose labels are
    /// known only when it runs: a `@workiq` step, or one with `workiq=`.
    pub fn brings_m365(&self) -> bool {
        self.is_workiq() || !self.workiq.is_empty()
    }

    /// Whether the step's model may read Microsoft 365 content through a folder's Work IQ
    /// server (`mcp=workiq`), whose labels its plan never learns.
    pub fn uses_workiq_tools(&self) -> bool {
        self.mcp.iter().any(|m| m == crate::workiq::gateway::SERVER)
    }

    /// Who a `@workiq` step shows as having done it: `workiq`, or `workiq:<agent id>`.
    pub fn workiq_name(&self) -> String {
        match &self.agent {
            Some(id) => format!("{WORKIQ_TARGET}:{id}"),
            None => WORKIQ_TARGET.to_owned(),
        }
    }

    /// Why this `@workiq` step can't be, if it can't: what it has that would make an answer
    /// from Microsoft 365 look like proof, or that has no meaning for it.
    fn workiq_refusal(&self) -> Option<String> {
        if !self.is_workiq() {
            return None;
        }
        let never_proof = |what: &str| {
            format!(
                "@workiq step '{}' can't have {what}: an answer from Microsoft 365 is context and never proof",
                self.id
            )
        };
        let has = [
            ("approve", self.approve),
            ("team", self.team.is_some()),
            ("claims=", !self.claims.is_empty()),
            ("force=", !self.force.is_empty()),
            ("verify=", !self.checks.is_empty()),
            ("mcp=", !self.mcp.is_empty()),
            ("skill=", !self.skills.is_empty()),
            ("attempts=", self.attempts.is_some()),
        ];
        if let Some((what, _)) = has.iter().find(|(_, present)| *present) {
            return Some(never_proof(what));
        }
        if self.fans_in() {
            return Some(format!(
                "@workiq step '{}' makes the Microsoft 365 changes one step proposed: apply= names that step, not {}",
                self.id,
                self.apply.join(",")
            ));
        }
        if let Some(proposer) = self.applies_changes() {
            let given = [
                ("agent=", self.agent.is_some()),
                ("save=", self.save.is_some()),
                ("context=", !self.context.is_empty()),
                ("workiq=", !self.workiq.is_empty()),
                ("a folder", self.share.is_some()),
            ];
            return given.iter().find(|(_, present)| *present).map(|(what, _)| {
                format!(
                    "@workiq step '{}' makes the Microsoft 365 changes step '{proposer}' proposed, as you signed them off: it can't have {what}",
                    self.id
                )
            });
        }
        let meaningless = [
            ("context=", !self.context.is_empty()),
            ("workiq=", !self.workiq.is_empty()),
            ("a folder", self.share.is_some()),
        ];
        meaningless.iter().find(|(_, present)| *present).map(|(what, _)| {
            format!(
                "@workiq step '{}' can't have {what}: it asks Work IQ with its own words and the results of the steps it runs after",
                self.id
            )
        })
    }

    /// The Work IQ strategy and capability names a `workiq=` list asks for: `all` is the
    /// `copilot` strategy over everything, a list with `connectors` is `copilot` over those
    /// capabilities (only it searches connectors), any other list is `grounding` over them.
    /// `None` when the step has no `workiq=`.
    pub fn workiq_request(&self) -> Option<(&'static str, Vec<&'static str>)> {
        workiq_request_for(&self.workiq)
    }

    /// What the step searches Work IQ for: the first sentence of its own words, capped.
    pub fn workiq_query(&self) -> String {
        let line = self.own_text().lines().next().unwrap_or_default();
        let end = line
            .match_indices(['?', '!', '.'])
            .map(|(i, punctuation)| i + punctuation.len())
            .find(|&end| {
                let rest = &line[end..];
                rest.is_empty() || rest.starts_with(char::is_whitespace)
            })
            .unwrap_or(line.len());
        line[..end]
            .trim()
            .chars()
            .take(WORKIQ_QUERY_CHARS)
            .collect()
    }
}
impl Step {
    /// The step's own words: what it was written with, before anything was put in
    /// front of its prompt.
    pub fn own_text(&self) -> &str {
        if self.brief.is_empty() {
            &self.prompt
        } else {
            &self.brief
        }
    }

    /// Remembers the step's own words before its prompt is changed.
    fn keep_brief(&mut self) {
        if self.brief.is_empty() {
            self.brief = self.prompt.clone();
        }
    }
}

/// A statement the plan must prove with evidence (`claim: ID text`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimDef {
    pub id: String,
    pub text: String,
}

/// An issue in the run's repository or an explicitly named GitHub repository, on the host it
/// names or on the one the plan's project or tracker gives it (see
/// [`crate::tracker::IssueResolver`]). Bare numbers retain their representation in saved runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NamedIssue {
    Local(u64),
    /// Before `Qualified`, which would read it and drop its host.
    Hosted {
        /// In lower case.
        host: String,
        repo: String,
        number: u64,
    },
    Qualified {
        repo: String,
        number: u64,
    },
}

/// What tells an issue from any other: its host, repository and number, in lower case, each
/// none where it isn't known.
pub(crate) type IssueKey = (Option<String>, Option<String>, u64);

impl NamedIssue {
    /// The issue `text` names without a host, as `#N` or `owner/repo#N`
    /// ([`crate::tracker::parse_issue_ref`] takes every form).
    pub fn parse(text: &str) -> Option<Self> {
        if let Some(number) = issue_number(text) {
            return Some(Self::Local(number));
        }
        let (repo, number) = text.split_once('#')?;
        if !crate::github::valid_repo_slug(repo)
            || !number.bytes().all(|digit| digit.is_ascii_digit())
        {
            return None;
        }
        Some(Self::Qualified {
            repo: repo.to_owned(),
            number: issue_number(number)?,
        })
    }

    pub fn repo(&self) -> Option<&str> {
        match self {
            Self::Local(_) => None,
            Self::Hosted { repo, .. } | Self::Qualified { repo, .. } => Some(repo),
        }
    }

    /// The host it names, if it names one.
    pub fn host(&self) -> Option<&str> {
        match self {
            Self::Hosted { host, .. } => Some(host),
            Self::Local(_) | Self::Qualified { .. } => None,
        }
    }

    pub fn number(&self) -> u64 {
        match self {
            Self::Local(number) | Self::Hosted { number, .. } | Self::Qualified { number, .. } => {
                *number
            }
        }
    }

    fn identity(&self, default_repo: Option<&str>) -> (Option<String>, u64) {
        (
            self.repo().or(default_repo).map(str::to_ascii_lowercase),
            self.number(),
        )
    }

    /// Whether it is `other`, when one that names no repository is in `repo` and one that names
    /// no host is on `host`. Hosts that aren't both known don't tell them apart.
    fn same(&self, other: &Self, repo: Option<&str>, host: Option<&str>) -> bool {
        let hosts = self.host().or(host).zip(other.host().or(host));
        self.identity(repo) == other.identity(repo)
            && hosts.is_none_or(|(a, b)| a.eq_ignore_ascii_case(b))
    }
}

impl std::fmt::Display for NamedIssue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(host) = self.host() {
            write!(formatter, "{host}/")?;
        }
        write!(
            formatter,
            "{}#{}",
            self.repo().unwrap_or_default(),
            self.number()
        )
    }
}

/// An existing work item in an Azure DevOps project's Azure Boards, as `track:` names it
/// (`ado:<organization>/<project>#N`, #1891): the run's Tasks go under it, and it tracks the
/// run in that project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedWorkItem {
    /// Its project, as `ado:<organization>/<project>` (see [`crate::tracker::BoardsProject`]).
    pub project: String,
    pub id: u64,
}

impl NamedWorkItem {
    /// The work item `text` names: none when it names no Azure DevOps project (`ado:…`), and
    /// an error when it does but isn't `ado:<organization>/<project>#N`.
    pub fn parse(text: &str) -> Option<Result<Self>> {
        let text = text.trim();
        if !crate::tracker::names_boards(text) {
            return None;
        }
        let form = || format!("{text:?} isn't a work item: write ado:<organization>/<project>#N");
        let named = text
            .rsplit_once('#')
            .filter(|(_, id)| !id.is_empty() && id.bytes().all(|digit| digit.is_ascii_digit()))
            .and_then(|(project, id)| Some((project, issue_number(id)?)))
            .with_context(form)
            .and_then(|(project, id)| {
                let project = crate::tracker::BoardsProject::parse(project).with_context(form)?;
                Ok(Self {
                    project: project.to_string(),
                    id,
                })
            });
        Some(named)
    }
}

impl std::fmt::Display for NamedWorkItem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}#{}", self.project, self.id)
    }
}

/// How a plan's run is tracked (`track:` line).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Track {
    /// `track: #12` or `track: owner/repo#12`: the run works on this issue.
    Issue(NamedIssue),
    /// `track: ado:<organization>/<project>#12`: the run works on this work item in Azure
    /// Boards (#1891).
    WorkItem(NamedWorkItem),
    /// `track: <title>`: a new issue with this title tracks the run.
    New(String),
    /// `track: off`: the run isn't tracked.
    Off,
}

/// What kind of work a plan is (`kind:` line): its tracked run's issues get the kind's
/// type and label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Something that works wrong.
    Bug,
    /// Something new.
    Feature,
    /// Something that works, made better.
    Enhancement,
    /// Documentation only.
    Docs,
    /// Work that isn't a change to a repository, such as a document,
    /// research, a decision or an event.
    Task,
}

impl Kind {
    /// Every kind, as `kind:` lists them.
    pub const ALL: [Kind; 5] = [
        Kind::Bug,
        Kind::Feature,
        Kind::Enhancement,
        Kind::Docs,
        Kind::Task,
    ];

    /// How `kind:` writes it.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Bug => "bug",
            Kind::Feature => "feature",
            Kind::Enhancement => "enhancement",
            Kind::Docs => "docs",
            Kind::Task => "task",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    #[serde(default)]
    pub claims: Vec<ClaimDef>,
    pub steps: Vec<Step>,
    /// Repository explicitly chosen by a `tracker:` line, or the Azure DevOps project
    /// (`ado:<organization>/<project>`) whose Azure Boards track the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracker: Option<String>,
    /// How its run is tracked (`track:`); by default, as a new issue when there is a
    /// tracking repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<Track>,
    /// The project of several repositories its work is in (`project:`, #1158): its run is
    /// tracked in the project's tracker, and its pull requests merge in the project's order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Don't write a retrospective for this run (`retro: off`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retro_off: bool,
    /// Keep this plan's sign-offs and declined PR comments for people (`delegate: off`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delegate_off: bool,
    /// Don't automatically resume this plan (`resume: off`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resume_off: bool,
    /// The model for model steps that don't set `model=`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The reasoning effort for model steps that don't set `effort=`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The context window for model steps that don't name one in `context=` (`context:`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<String>,
    /// What kind of work it is (`kind:`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    /// Its description in Markdown (`about:`), whose first line is its summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// Where its steps run the checks their folder's pull request CI also runs (`checks:`);
    /// by default, as the profile says (`proofkin plan checks`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<crate::profile::PlanChecks>,
    /// What the plan waits for before any step starts (`wait:` lines, #1094).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waits: Vec<Wait>,
    /// It waits for nothing (`wait: off`, #2577), not even the overlapping work the plan
    /// conventions of its folders make a plan wait for at its start (`wait: overlapping`):
    /// the plan check's **Run without waiting** sets it. It has no other `wait:` line.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wait_off: bool,
    /// The pull requests the plan takes over (`supersedes: #N, owner/repo#N`, #2529): a bare
    /// `#N` is in the repository of its steps' folders. They make no wait: the overlap waits
    /// its folders' plan conventions add leave them out, and the plan can't wait for one, since
    /// each closes only once the plan's own pull request merges.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<NamedIssue>,
    /// How much its work matters (`priority:`, #1839); none: normal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<Priority>,
}

impl Plan {
    /// Its priority: as its `priority:` line says, else normal.
    pub fn priority(&self) -> Priority {
        self.priority.unwrap_or_default()
    }

    /// Whether the plan takes over (`supersedes:`) pull request `number` of `repo`
    /// (`owner/repo`), a repository its steps' folders are in.
    pub fn supersedes_pull(&self, repo: &str, number: u64) -> bool {
        waits::supersedes(&self.supersedes, repo, number)
    }

    /// The plan as it is sent: each step's `skill=` instructions and `context=`
    /// knowledge put in front of its prompt. Fails if a skill or topic doesn't exist. A skill
    /// that only the step's folder's linked repository keeps is sent by name, with no text:
    /// the worker puts the repository's skill in the prompt (see [`Skills::sections_in`]).
    /// It is looked up in the boss's clone of the repository, which a run's start brings up
    /// to date first ([`crate::github::clones::Clones::update_plan`]), so a skill the
    /// repository added since the clone was made is found (#1576).
    ///
    /// The owner's topics and skills go only within their sharing scopes (#1551, see
    /// [`crate::knowledge::scope`]): a private one is left out here, not even named, and each
    /// step keeps where the others are in its prompt ([`Step::shared`]), so the send leaves
    /// out of the prompt of the peer that gets it, whichever that turns out to be, what their
    /// scopes keep from it.
    pub fn prepare(&self, kb: &KnowledgeBase, skills: &Skills) -> Result<Plan> {
        let mut plan = self.with_knowledge(kb)?;
        for step in &mut plan.steps {
            self.apply_model_defaults(step);
            let workiq = step.is_workiq();
            let agent = match step.agent.as_ref().filter(|_| !workiq) {
                Some(name) => Some(
                    skills
                        .agent(name)
                        .with_context(|| format!("step '{}'", step.id))?,
                ),
                None => None,
            };
            if let Some(agent) = &agent {
                step.skills = union(&agent.skills, &step.skills);
                step.mcp = union(&agent.mcp, &step.mcp);
                // The agent's model, unless the step or plan names one.
                if step.model.is_none() && step.runs_model() {
                    step.model = agent.model.clone();
                }
                // A factory agent's release, as its evidence and the run's record name it.
                if let Some(version) = &agent.version {
                    step.agent = Some(format!("{}@{version}", agent.name));
                }
            }
            if step.skills.is_empty() && agent.is_none() {
                continue;
            }
            let mut instructions = agent
                .map(|a| format!("\n### Agent: {}\n{}\n", a.name, a.instructions))
                .unwrap_or_default();
            let found = skills
                .step_sections(&step.skills, step.share.as_deref())
                .with_context(|| format!("step '{}'", step.id))?;
            // Where the skills' sections start in the prompt.
            let skills_at = crate::repo_skill::INSTRUCTIONS.len() + instructions.len();
            instructions += &found.text;
            step.skill_sections = found.sections;
            let (placed, private): (Vec<_>, Vec<_>) =
                found.parts.into_iter().partition(|p| p.at.is_some());
            // A private skill goes into no step's prompt, not even by name.
            step.skills
                .retain(|name| !private.iter().any(|part| &part.name == name));
            step.shared.extend(private);
            // Only skills its folder's repository keeps: the worker puts them in front.
            if instructions.is_empty() {
                continue;
            }
            step.keep_brief();
            let head = format!("{}{instructions}\n---\n", crate::repo_skill::INSTRUCTIONS);
            // The knowledge already in its prompt comes after the instructions.
            step.shared = std::mem::take(&mut step.shared)
                .into_iter()
                .map(|part| part.shifted(head.len()))
                .collect();
            step.shared
                .extend(placed.into_iter().map(|part| part.shifted(skills_at)));
            step.prompt = format!("{head}{}", step.prompt);
        }
        Ok(plan)
    }

    /// The plan with each step's `context=` knowledge put in front of its prompt.
    /// Fails if a topic doesn't exist. A private topic is left out (see [`Plan::prepare`]),
    /// and a step whose topics are all private gets no knowledge.
    pub fn with_knowledge(&self, kb: &KnowledgeBase) -> Result<Plan> {
        let mut plan = self.marked(kb);
        for step in &mut plan.steps {
            if step.context.is_empty() {
                continue;
            }
            check_topics(kb, &step.context).with_context(|| format!("step '{}'", step.id))?;
            let found = kb
                .step_context(&step.context)
                .with_context(|| format!("step '{}'", step.id))?;
            let (placed, private): (Vec<_>, Vec<_>) =
                found.parts.into_iter().partition(|p| p.at.is_some());
            step.shared.extend(private);
            if found.text.is_empty() && found.private > 0 {
                continue;
            }
            step.keep_brief();
            step.shared.extend(
                placed
                    .into_iter()
                    .map(|part| part.shifted(sharing::KNOWLEDGE.len())),
            );
            step.prompt = format!("{}{}\n---\n{}", sharing::KNOWLEDGE, found.text, step.prompt);
        }
        Ok(plan)
    }

    /// The plan with its Microsoft 365 marks set: a step is marked when it already is (the
    /// `workiq=` option and `@workiq` steps set it), when it asks for `mcp=workiq` (with the
    /// label `unknown`: what its model reads there isn't known here), or when a `context=`
    /// topic is, with the union of the labels, and a step is marked when a step it runs
    /// `after` is, because it gets that step's output. Topics that don't exist are left out
    /// here; the plan check reports them.
    pub fn marked(&self, kb: &KnowledgeBase) -> Plan {
        self.marked_with(kb, &HashMap::new())
    }

    /// [`Plan::marked`] where `seeds` adds labels to steps by id: the labels a `workiq=`
    /// step's results can have, when they are known (the grant of the peer it goes to).
    /// A step with `workiq=` is always marked.
    pub fn marked_with(&self, kb: &KnowledgeBase, seeds: &HashMap<String, Vec<String>>) -> Plan {
        let mut plan = self.clone();
        for step in &mut plan.steps {
            let mut labels = kb.marks(&step.context);
            if step.brings_m365() {
                let seed = seeds.get(&step.id).map(Vec::as_slice).unwrap_or_default();
                labels = Some(union_labels(labels.as_deref().unwrap_or_default(), seed));
            }
            if step.uses_workiq_tools() {
                // What its model reads through Work IQ has labels this plan never learns, so
                // nothing made from it goes to a peer.
                let unknown = [crate::workiq::content::UNKNOWN.to_owned()];
                labels = Some(union_labels(
                    labels.as_deref().unwrap_or_default(),
                    &unknown,
                ));
            }
            if let Some(labels) = labels {
                step.m365 = Some(union_labels(
                    step.m365.as_deref().unwrap_or_default(),
                    &labels,
                ));
            }
        }
        loop {
            let marked: HashMap<String, Vec<String>> = plan
                .steps
                .iter()
                .filter_map(|s| Some((s.id.clone(), s.m365.clone()?)))
                .collect();
            let mut changed = false;
            for step in &mut plan.steps {
                for labels in step.after.iter().filter_map(|d| marked.get(d)) {
                    let merged = union_labels(step.m365.as_deref().unwrap_or_default(), labels);
                    if step.m365.as_ref() != Some(&merged) {
                        step.m365 = Some(merged);
                        changed = true;
                    }
                }
            }
            if !changed {
                return plan;
            }
        }
    }
}

/// Why a step's Microsoft 365 content may not go to a peer (see [`Recipients::m365_refusal`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M365Refusal {
    /// The content's labels.
    pub needed: Vec<String>,
    pub cause: M365Cause,
    /// The command that grants the peer those labels, unless its machine is a personal one,
    /// where Microsoft 365 content never goes.
    pub grant: Option<String>,
}

/// What stands between a peer and a step's Microsoft 365 content.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum M365Cause {
    /// It has no grant.
    NoGrant,
    /// Its grant doesn't include these labels.
    Outside(Vec<String>),
}

impl M365Refusal {
    /// The refusal of step `step` for the peer `name`, in a sentence and what to do.
    pub fn text(&self, step: &str, name: &str) -> String {
        let fix = match &self.grant {
            Some(command) => format!("Grant it with: {command}"),
            None => format!(
                "{name} is a personal machine, and {}",
                crate::work_guard::M365_STAYS
            ),
        };
        format!(
            "step '{step}' gets Microsoft 365 content (labels: {}) that {name} may not receive: \
             {}. {fix}",
            self.needed.join(", "),
            self.cause.why(false)
        )
    }
}

impl M365Cause {
    /// The cause in words, of one peer ("it has no Microsoft 365 grant") or of several.
    pub fn why(&self, several: bool) -> String {
        match (self, several) {
            (Self::NoGrant, false) => "it has no Microsoft 365 grant".to_owned(),
            (Self::NoGrant, true) => "none of them has a Microsoft 365 grant".to_owned(),
            (Self::Outside(labels), false) => {
                format!("its grant doesn't include {}", labels.join(", "))
            }
            (Self::Outside(labels), true) => {
                format!("their grants don't include {}", labels.join(", "))
            }
        }
    }
}

/// Who may receive Microsoft 365 content (docs/work-iq.md, section 4): the peers the
/// allowlist grants it to, for the labels it names, and the owner's own digital workers,
/// who may have all of it. With the GitHub accounts it knows, it also says who a pull
/// request step asks to review.
#[derive(Debug, Clone, Default)]
pub struct Recipients {
    pub trust: TrustStore,
    /// The endpoint ids of the owner's digital workers.
    pub workers: Vec<EndpointId>,
    /// The owner's own besides the allowlist's marks (see [`TrustStore::owns`]): a plan this
    /// agent's model makes for a peer that isn't waits for the owner (see
    /// [`Recipients::others_peers`]).
    pub own: crate::trust::Own,
    /// The profile the grants are made in, for the command that adds one.
    pub profile: Option<String>,
    /// Whether the profile has a Work IQ account for `workiq=` steps.
    pub workiq_account: bool,
    /// Whether the profile allows Microsoft 365 changes (`@workiq apply=` steps, see
    /// [`crate::profile::ProfileConfig::workiq_changes`]).
    pub workiq_changes: bool,
    /// The profile's own GitHub login (see [`crate::profile::Profile::github_user`]): pull
    /// request steps ask it to review for `reviewers=me` and for the owner's own sign-offs.
    pub github: Option<String>,
    /// The host of the profile's GitHub account: pull request steps ask peers to review only
    /// with accounts they proved there (none: wherever they proved one).
    pub github_host: Option<String>,
    /// Where the profile keeps its evidence runs: `base=` steps start from their work (see
    /// [`base_patch`]), and squads learn from them how their members' checks did (see
    /// [`choose_peer`]).
    pub runs_dir: Option<std::path::PathBuf>,
    /// Which repositories are work repositories, whose folders stay on company-managed
    /// machines (#2311, see [`crate::work_guard`]): the profile's work accounts and connected
    /// repositories. Without them, only Azure Repos and GitHub Enterprise ones are.
    pub work: crate::work_guard::WorkAccounts,
    /// The owner's profile, for the plan check to say which issues' text the steps get (see
    /// [`preflight`]). Without it, that is checked as each step is sent. On the heap: a plan run
    /// has several of these in its stack frame, which a test thread's 2 MiB stack must fit.
    pub owner: Option<Arc<crate::profile::Profile>>,
    /// What the agent makes of its connected peers' offers to review pull requests, for the plan
    /// check (#4770). None when no agent runs.
    pub judged_offers: Option<Arc<crate::agent::JudgedOffers>>,
}

impl Recipients {
    pub fn new(trust: TrustStore, workers: Vec<EndpointId>) -> Self {
        Self {
            trust,
            own: crate::trust::Own {
                account: None,
                peers: workers.clone(),
            },
            workers,
            profile: None,
            workiq_account: false,
            workiq_changes: false,
            github: None,
            github_host: None,
            runs_dir: None,
            work: Default::default(),
            owner: None,
            judged_offers: None,
        }
    }

    /// `agent`'s allowlist now and `profile`'s digital workers. If the workers can't be
    /// read, none counts as one: the check gets stricter, not looser.
    pub fn of(agent: &Agent, profile: &crate::profile::Profile) -> Self {
        Self {
            judged_offers: Some(Arc::new(agent.judged_offers())),
            ..Self::with_trust(agent.trusted(), profile)
        }
    }

    /// [`Recipients::of`] with allowlist `trust`, for when no agent runs (the CLI).
    pub fn with_trust(trust: TrustStore, profile: &crate::profile::Profile) -> Self {
        Self {
            trust,
            workers: crate::workers::worker_ids(profile).unwrap_or_default(),
            own: crate::trust::Own::of(profile),
            profile: Some(profile.name.clone()),
            workiq_account: profile.workiq_account().is_ok(),
            workiq_changes: profile.config.workiq_changes.is_some(),
            github: profile.github_user(),
            github_host: profile.github_host(),
            runs_dir: Some(profile.runs_dir()),
            work: crate::work_guard::WorkAccounts::or_strict(profile),
            owner: Some(Arc::new(profile.clone())),
            judged_offers: None,
        }
    }

    /// The GitHub login pull request steps ask peer `id` to review with: the account it
    /// proved (see [`TrustStore::review_login`]), never one typed for it.
    pub fn peer_login(&self, id: &EndpointId) -> Option<String> {
        self.trust
            .review_login(id, self.github_host.as_deref())
            .map(str::to_owned)
    }

    /// The audience `id` is: the owner's digital worker, a peer with a grant, or none.
    pub fn audience_of(&self, id: &EndpointId) -> Option<Audience> {
        self.trust.audience_for(id, &self.workers)
    }

    /// The peers `steps` would run on that are another person's (#1213), by their allowlist
    /// names, sorted: a peer a step names, or a member of a squad one names (`#any`: every
    /// peer on the allowlist), unless it is the owner's own as [`TrustStore::owns`] tells it
    /// (one of the owner's digital workers, marked as the owner's own, or proven to be on one
    /// of the owner's GitHub accounts). A GitHub login typed for a peer plays no part. A name
    /// not on the allowlist runs nothing here, and `@me` is this agent.
    pub fn others_peers<'a>(
        &self,
        steps: impl IntoIterator<Item = &'a Step>,
        squads: &SquadStore,
    ) -> Vec<String> {
        self.others_at(steps.into_iter().map(|step| &step.target), squads)
    }

    /// [`Recipients::others_peers`] of steps that run on `targets`: a peer, or a squad's
    /// members.
    pub fn others_at<'a>(
        &self,
        targets: impl IntoIterator<Item = &'a Target>,
        squads: &SquadStore,
    ) -> Vec<String> {
        self.named(targets, squads)
            .into_iter()
            .filter(|name| {
                self.trust
                    .get_by_name(name)
                    .is_some_and(|peer| !self.trust.owns(&self.own, &peer.id))
            })
            .collect()
    }

    /// The names `targets` may run on, on the allowlist or not: a peer's, or a squad's members'
    /// (`#any`: every peer on the allowlist).
    pub(crate) fn named<'a>(
        &self,
        targets: impl IntoIterator<Item = &'a Target>,
        squads: &SquadStore,
    ) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for target in targets {
            match target {
                Target::Peer(name) => {
                    names.insert(name.clone());
                }
                Target::Squad(name) if squads.is_any(name) => {
                    names.extend(self.trust.peers.iter().map(|p| p.name.clone()));
                }
                Target::Squad(name) => {
                    if let Some(squad) = squads.get(name) {
                        names.extend(squad.members.iter().cloned());
                    }
                }
                Target::Workiq => {}
            }
        }
        names
    }

    /// [`Recipients::refusal`] for a step whose content is Microsoft 365 `labels`, with
    /// `labels` empty when none are known (yet): then only the grant itself is needed.
    pub fn refusal_for_labels(
        &self,
        step: &Step,
        labels: &[String],
        name: &str,
        id: &EndpointId,
    ) -> Option<String> {
        let refused = self.m365_refusal_for_labels(step, labels, name, id)?;
        Some(refused.text(&step.id, name))
    }

    /// [`Recipients::refusal_for_labels`] in parts, for the plan check to group by cause.
    pub fn m365_refusal_for_labels(
        &self,
        step: &Step,
        labels: &[String],
        name: &str,
        id: &EndpointId,
    ) -> Option<M365Refusal> {
        if labels.is_empty() && matches!(self.audience_of(id), Some(Audience::Peer { .. })) {
            return None;
        }
        let mut marked = step.clone();
        marked.m365 = Some(labels.to_vec());
        self.m365_refusal(&marked, name, id)
    }

    /// Why `step`'s content may not go to the peer `name` (`id`), if it may not: it has no
    /// grant, or a label is outside it. Names the step, the peer, the labels and the command
    /// that grants them, unless the peer's machine is a personal one, where no grant helps.
    pub fn refusal(&self, step: &Step, name: &str, id: &EndpointId) -> Option<String> {
        let refused = self.m365_refusal(step, name, id)?;
        Some(refused.text(&step.id, name))
    }

    /// [`Recipients::refusal`] in parts, for the plan check to group by cause.
    pub fn m365_refusal(&self, step: &Step, name: &str, id: &EndpointId) -> Option<M365Refusal> {
        let labels = step.m365.as_ref()?;
        let needed = if labels.is_empty() {
            vec![UNLABELED.to_owned()]
        } else {
            labels.clone()
        };
        let (granted, cause) = match self.trust.audience_for(id, &self.workers) {
            Some(Audience::Local) => return None,
            Some(Audience::Peer { labels: granted }) => {
                let outside: Vec<String> = needed
                    .iter()
                    .filter(|l| !granted.iter().any(|g| g.trim().eq_ignore_ascii_case(l)))
                    .cloned()
                    .collect();
                if outside.is_empty() {
                    return None;
                }
                (granted, M365Cause::Outside(outside))
            }
            None => (Vec::new(), M365Cause::NoGrant),
        };
        let personal = self.trust.management_by_id(id) == crate::device::Management::Personal;
        let grant =
            (!personal).then(|| self.grant_command(id, name, &union_labels(&granted, &needed)));
        Some(M365Refusal {
            needed,
            cause,
            grant,
        })
    }

    /// The command that grants the peer `name` (`id`) Microsoft 365 content with `labels`,
    /// keeping the rest of its allowlist entry (`peers allow` replaces it).
    pub fn grant_command(&self, id: &EndpointId, name: &str, labels: &[String]) -> String {
        let mut command = format!("proofkin peers allow {id} --name {name}");
        if let Some(profile) = &self.profile {
            command += &format!(" --profile {profile}");
        }
        let entry = self.trust.get(id);
        if let Some(peer) = entry.filter(|p| p.can_delegate) {
            command += &format!(
                " --delegate --access {} --tasks-per-hour {} --share {}",
                peer.access,
                peer.tasks_per_hour,
                peer.shares.join(",")
            );
        }
        command += &format!(" --m365 {}", labels.join(","));
        if entry.and_then(|p| p.m365.as_ref()).is_some_and(|g| g.tools) {
            command += " --m365-tools";
        }
        command
    }
}

/// Saves the result of every finished step with `save=` into `kb`, if its evidence
/// was verified (or it ran locally); returns the topics written. A step with Microsoft 365
/// content (its own, the steps' before it, or what its peer's evidence says its result
/// holds) saves its topic marked as such, with those labels. A `@workiq` step's answer has
/// no evidence to verify: it is saved as an answer from Work IQ, marked.
pub fn save_knowledge(
    kb: &KnowledgeBase,
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    run_id: &str,
) -> Vec<String> {
    let mut saved = Vec::new();
    let plan = with_result_labels(plan, states).marked(kb);
    for step in &plan.steps {
        let (
            Some(topic),
            Some(StepState::Done {
                peer,
                output,
                verified,
                ..
            }),
        ) = (&step.save, states.get(&step.id))
        else {
            continue;
        };
        let source = if step.is_workiq() {
            format!(
                "run {run_id}, step {} was a Work IQ answer from {peer} (cited, unverified)",
                step.id
            )
        } else if *verified {
            format!(
                "run {run_id}, step {} by {peer} (signed, verified)",
                step.id
            )
        } else {
            continue;
        };
        let text = match &step.m365 {
            Some(labels) => with_mark(output, labels),
            None => output.clone(),
        };
        if kb.write(topic, &text, &source).is_ok() {
            saved.push(topic.clone());
        }
    }
    saved
}

/// Where a step is in its life.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum StepState {
    Waiting,
    WaitingForPeer {
        progress: Progress,
    },
    Running {
        peer: String,
        /// What the peer's runtime last said it is doing (newer peers report it).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        progress: Option<crate::protocol::Progress>,
    },
    Done {
        peer: String,
        output: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evidence: Option<Evidence>,
        /// The evidence is signed by `peer` for exactly this output.
        #[serde(default)]
        verified: bool,
        /// The step's commit as a patch (kept out of JSON; saved next to run reports).
        #[serde(skip)]
        patch: Option<String>,
        /// The model that did the work, as `peer` said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// What its card and report say about where it ran: a handoff, or a step
        /// that checked work on the peer that made it, as no other member could.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// For a pull request step: the pull request it ended with (#2468). None for other
        /// steps, and in records saved before it was kept.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pull: Option<Box<FinishedPull>>,
        /// What the work it started from was made on (#2480): each earlier step's patch it
        /// applied, by step (`base=RUN:STEP` for an earlier run's), as the SHA-256 of that
        /// patch then. A fan-in after it reads it (see `fan_in::applied_work`), across
        /// restarts and resumes. None where it isn't known, as in runs from before it was
        /// kept: a fan-in then merges the step's work whole.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        built_on: Option<BTreeMap<String, String>>,
        /// The repository it worked in, as its peer's folder was linked when it was sent
        /// (#4643): only a step in a pull request's own repository writes its description.
        /// None where it isn't known, as in runs from before it was kept.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<crate::project::StepRepo>,
        /// The agents whose kept work it went on from, `peer` not among them unless it came back
        /// (#4770): its work holds theirs. Empty in runs from before it was kept.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        handed_on_by: Vec<Maker>,
    },
    Failed {
        peer: Option<String>,
        error: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evidence: Option<Evidence>,
        #[serde(default)]
        verified: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// A stop reported by the runtime or transport, not inferred from task output.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_stop: Option<String>,
        /// Its own answer failed it (#4569, see [`answers`]): all its peer sent back, which its
        /// evidence is signed for. `error` says what of the answer failed it. None for any other
        /// failure, whose `error` is what its peer sent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        judged: Option<String>,
    },
    Skipped {
        reason: String,
    },
    Cancelled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer: Option<String>,
        by: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
}

/// An agent that did work of a step: its name then, and its endpoint ID if known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Maker {
    pub peer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<EndpointId>,
}

impl Maker {
    /// `peer`, by the endpoint ID that signed `evidence` where that is `verified`.
    fn of(peer: &str, evidence: Option<&Evidence>, verified: bool) -> Self {
        let signed = evidence.filter(|_| verified);
        Self {
            peer: peer.to_owned(),
            id: signed.and_then(|evidence| evidence.signer_id.parse().ok()),
        }
    }
}

/// The pull request a pull request step ended with, as the boss followed it (#2468): kept in
/// its finished state and its run's record, so a run that resumes it shows that pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishedPull {
    pub number: u64,
    pub url: String,
    /// Merged, else closed without being merged.
    pub merged: bool,
}

impl FinishedPull {
    /// The pull request as its step's task links to it.
    pub fn link(&self) -> crate::pulls::retry::PullRef {
        crate::pulls::retry::PullRef {
            number: self.number,
            url: self.url.clone(),
        }
    }
}

impl StepState {
    pub fn finished(&self) -> bool {
        !matches!(
            self,
            Self::Waiting | Self::WaitingForPeer { .. } | Self::Running { .. }
        )
    }

    pub fn failed(peer: Option<String>, error: String) -> Self {
        StepState::Failed {
            peer,
            error,
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: None,
            judged: None,
        }
    }

    fn from_error(peer: Option<String>, error: &anyhow::Error) -> Self {
        StepState::Failed {
            peer,
            error: format!("{error:#}"),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: error
                .downcast_ref::<crate::agent::PeerGone>()
                .map(ToString::to_string),
            judged: None,
        }
    }

    /// The model that did the step's work, if its peer said.
    pub fn model(&self) -> Option<&str> {
        match self {
            StepState::Done { model, .. } | StepState::Failed { model, .. } => model.as_deref(),
            _ => None,
        }
    }

    /// What the step's card and result say about where it ran, if anything.
    pub fn note(&self) -> Option<&str> {
        match self {
            StepState::Done { note, .. } | StepState::Failed { note, .. } => note.as_deref(),
            _ => None,
        }
    }

    /// The pull request a done pull request step ended with, if it was kept.
    pub fn finished_pull(&self) -> Option<&FinishedPull> {
        match self {
            StepState::Done { pull, .. } => pull.as_deref(),
            _ => None,
        }
    }

    /// A done pull request step's state with `followed`, the pull request the boss saw it
    /// follow (#2468): merged unless its result says it was closed without being merged. One
    /// whose result names another pull request keeps none, and so does any other state.
    pub(crate) fn with_pull(mut self, followed: Option<&crate::pulls::retry::PullRef>) -> Self {
        let Some(followed) = followed else {
            return self;
        };
        let outcome = crate::runs::step_outcome(&self, true).unwrap_or_default();
        let named = outcome
            .strip_prefix("pull request #")
            .and_then(|rest| rest.split(' ').next())
            .and_then(|number| number.parse::<u64>().ok());
        if named.is_some_and(|number| number != followed.number) {
            return self;
        }
        if let StepState::Done { pull, .. } = &mut self {
            *pull = Some(Box::new(FinishedPull {
                number: followed.number,
                url: followed.url.clone(),
                merged: !outcome.ends_with("closed without being merged"),
            }));
        }
        self
    }

    /// The state with `said` as its note (see [`StepState::note`]): only a finished step
    /// that ran on a peer has one.
    fn noted(mut self, said: Option<String>) -> Self {
        if let StepState::Done { note, .. } | StepState::Failed { note, .. } = &mut self {
            *note = said;
        }
        self
    }

    /// What a done step's work started from was made on, if known (see
    /// [`StepState::Done::built_on`]).
    pub(crate) fn built_on(&self) -> Option<&BTreeMap<String, String>> {
        match self {
            StepState::Done { built_on, .. } => built_on.as_ref(),
            _ => None,
        }
    }

    /// The state with `made_on` as what its work started from was made on: only a done step
    /// keeps it.
    fn built_on_with(mut self, made_on: Option<BTreeMap<String, String>>) -> Self {
        if let StepState::Done { built_on, .. } = &mut self {
            *built_on = made_on;
        }
        self
    }

    /// The repository a done step worked in, if known (see [`StepState::Done::repo`]).
    pub(crate) fn repo(&self) -> Option<&crate::project::StepRepo> {
        match self {
            StepState::Done { repo, .. } => repo.as_ref(),
            _ => None,
        }
    }

    /// The state with `worked_in` as the repository its step worked in: only a done step
    /// keeps it.
    fn worked_in(mut self, worked_in: Option<crate::project::StepRepo>) -> Self {
        if let StepState::Done { repo, .. } = &mut self {
            *repo = worked_in;
        }
        self
    }

    /// The agents whose work a done step's result holds: the one that finished it, and those
    /// whose kept work it went on from (see [`StepState::Done::handed_on_by`]).
    pub(crate) fn makers(&self) -> Vec<Maker> {
        let StepState::Done {
            peer,
            evidence,
            verified,
            handed_on_by,
            ..
        } = self
        else {
            return Vec::new();
        };
        let mut makers = handed_on_by.clone();
        makers.push(Maker::of(peer, evidence.as_ref(), *verified));
        makers
    }

    /// The state with `makers` as the agents whose kept work its step went on from: only a done
    /// step keeps them.
    fn with_handed_on_by(mut self, makers: Vec<Maker>) -> Self {
        if let StepState::Done { handed_on_by, .. } = &mut self {
            *handed_on_by = makers;
        }
        self
    }

    /// The step's state from what `peer` sent back. Evidence that isn't signed by
    /// `peer`, or a result that says it succeeded without the evidence its requested
    /// checks or sign-off need, fails the step.
    pub(crate) fn from_delivered(peer: String, step: &Step, d: Delivered) -> Self {
        let problem = match &d.evidence {
            Some(_) if !d.verified => Some(format!("the evidence isn't validly signed by {peer}")),
            None if d.ok && (!step.checks.is_empty() || step.approve) => {
                Some(format!("{peer} sent no evidence (an older version?)"))
            }
            _ => None,
        };
        if d.ok && problem.is_none() {
            return StepState::Done {
                peer,
                output: d.output,
                evidence: d.evidence,
                verified: d.verified,
                patch: d.patch,
                model: d.model,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            };
        }
        let machine_stop = if problem.is_none()
            && !d.ok
            && !d
                .evidence
                .as_ref()
                .is_some_and(|e| e.kind == crate::evidence::EvidenceKind::Approval)
        {
            // Older peers sent a refusal with this fixed message when they shut down, and
            // one with no stop when they installed an upgrade (#1264).
            d.stopped.or_else(|| {
                (d.refused
                    && d.evidence.is_none()
                    && (d
                        .output
                        .strip_suffix(" stopped before it finished the task")
                        .is_some_and(crate::profile::name_ok)
                        || crate::agent::installing_upgrade(&d.output)))
                .then(|| d.output.clone())
            })
        } else {
            None
        };
        StepState::Failed {
            peer: Some(peer),
            error: match problem {
                Some(problem) => format!("{problem}\n\n{}", d.output),
                None => d.output,
            },
            evidence: d.evidence,
            verified: d.verified,
            model: d.model,
            note: None,
            machine_stop,
            judged: None,
        }
    }
}

/// The steps `id` waits for, directly or through others.
pub fn ancestors(plan: &Plan, id: &str) -> std::collections::BTreeSet<String> {
    let mut found = std::collections::BTreeSet::new();
    let mut todo = vec![id.to_owned()];
    while let Some(current) = todo.pop() {
        if let Some(step) = plan.steps.iter().find(|s| s.id == current) {
            for dep in &step.after {
                if found.insert(dep.clone()) {
                    todo.push(dep.clone());
                }
            }
        }
    }
    found
}

/// What a plan run is part of: its id and, for a lead's team run, the agents the work
/// came down from (see [`run_plan_with`]).
#[derive(Debug, Clone, Default)]
pub struct RunContext {
    /// Sent with each step, so its peer can tell (and show) whose work it is.
    pub run_id: Option<String>,
    /// The plan's ID (see [`crate::runs::RunRecord::plan`]), sent with each step as well:
    /// a pull request step's description names it.
    pub plan: Option<u64>,
    /// The repositories its steps work in: its tracker may be the one they or its project map to
    /// (see [`crate::tracker::run_repository`]).
    pub repos: crate::tracker::WorkRepos,
    /// The agents the work came down from, top first: no step runs on one of them, and
    /// team steps pass the chain on (with this agent added), so work never loops.
    pub chain: Vec<EndpointId>,
    /// For team runs, whether the requester understands signed pull request check evidence.
    pub record_pull_request_checks: bool,
    /// The issues each step's task carries, by step (`owner/repo#N`, see
    /// [`crate::tracker`]), as they are when it is sent: its commit references them, a pull
    /// request closes them. The run's tracking adds the step issues it makes after the run
    /// started (see [`crate::tracker::Tracking::refs`]). For a run tracked in Azure Boards, the
    /// work item each pull request step's pull request links instead (#1891).
    pub issues: crate::tracker::IssueRefs,
    /// The text of the plan's issues each step gets, by step (see
    /// [`crate::tracker::Tracking::texts`]): the issue it works on (`issue=#N`) first, then
    /// each other issue of the plan its own words name. They are put in front of its task as
    /// external content, so the plan needn't repeat them and the model needn't look them up:
    /// its sandbox can't reach GitHub (#2460). A comment added to one of them while the run
    /// runs is in the tasks sent from then on (#2522).
    pub issue_texts: crate::tracker::IssueTexts,
    /// Who may receive Microsoft 365 content: each marked step is checked against it
    /// (with the allowlist as it is then) before its task is sent.
    pub recipients: Recipients,
    /// Where `workiq=` steps search Microsoft 365 (see [`work_context`]); none if no step
    /// uses it.
    pub work_context: Option<Arc<dyn WorkContext>>,
    /// What those searches found, by step: for the run record, kept on this machine.
    pub work_log: WorkLog,
    /// The run as it was before its agent restarted (see [`Resume`]); empty for a new run.
    pub resume: Resume,
    /// Told each step's work as it is sent, so the run can go on after a restart (see
    /// [`SentStep`]); with one, that work is also left running when the agent stops.
    pub journal: Option<Journal>,
    /// Told the timeout clocks of the tasks it waits for as they go on, so that they go on
    /// after a restart (#4360).
    pub clocks: Option<ClockJournal>,
    /// Told what became of each step the run waited for at a peer when this agent restarted
    /// (#1991): sent again, or why not.
    pub restarts: Option<RestartNotes>,
    /// Explicit cancellation (as opposed to a restart, which leaves journaled work running).
    pub cancellation: RunCancellation,
    /// What its owner paused of it (see [`Paused`]).
    pub pauses: RunPauses,
    /// Where its owner, or a pinned step's fallback, moved steps that hadn't started (see
    /// [`Moves`]).
    pub moves: RunMoves,
    /// The work its steps' timeouts cut short, and the failed steps its owner tried again now
    /// (#2962, see [`retry_now`]).
    pub retries: RunRetries,
    /// How long one minute of `move-after=` lasts (none: a minute); tests shorten it.
    #[doc(hidden)]
    pub fallback_minute: Option<Duration>,
    /// How often a running step's card refreshes its timeout (tests shorten it).
    #[doc(hidden)]
    pub clock_look: Option<Duration>,
    /// Where each `approve @me` sign-off is also told in Microsoft 365, when the profile
    /// turned that on (see [`notices`]).
    pub notices: Option<Arc<Notifier>>,
    /// Output-free facts for a retrospective once the run ends.
    pub retro: crate::retro::Trace,
    /// Where each step's time, tokens, premium requests and retries go, kept beside the run's
    /// record as it goes (#2267, see [`crate::run_ledger`]); none for a run that isn't saved.
    pub ledger: crate::run_ledger::Ledger,
    /// The development facts its steps' peers told, for development lessons from its merged
    /// pull requests once the run ends (see [`crate::repo_lessons`]).
    pub lessons: crate::repo_lessons::Trace,
    /// The boss's profile for its own runs, not team runs it leads for a peer.
    pub owner_profile: Option<crate::profile::Profile>,
    /// Only the repository's release flow supplies this, never the plan or a peer.
    pub release_bump: Option<ReleaseBump>,
    /// It bumps the version of an automatic release, or resumes a run that did, as its record
    /// says: it opens and merges its pull request only while the boss's owner lets it release
    /// the repository (#4742).
    pub release: bool,
    /// The skills, with the factory, its pinned steps' releases are resolved with and checked
    /// again with before each is sent (#3048), when it has no `owner_profile`: a team run's,
    /// its leader's profile's, which prepared its plan.
    pub skills: Option<crate::skills::Skills>,
    /// How the boss waits for CI before merging, including unattended pulls (tests shorten it).
    #[doc(hidden)]
    pub merge_checks: crate::pulls::ChecksWait,
    /// The images its steps carry (#1401), kept with the plan in the profile (see
    /// [`StepImages`]); none for a team run, which never gets any.
    pub images: StepImages,
    /// The boss's line of the work waiting for room, which its steps wait in (#1839): the boss's
    /// plan runs share it, so the step ahead in line takes room first. A run has a line of its
    /// own unless given one.
    pub line: Line,
    /// Its plan's priority, the order its owner set by hand and its steps' waits in line
    /// (#1839), kept with the run.
    pub order: RunOrder,
}

/// The images a run's steps carry (#1401): each step's are kept with the plan in the profile,
/// in an [`ImageStore`] under the step's key (its task's id in the web UI), never in the
/// plan's text. They are read as the step is sent, so images given to a step before it runs
/// go with it, and only with its task, to the peer that runs it: never to other steps, nor to
/// later steps with its results, nor to the tracker or to knowledge. A step that carries
/// images goes only to a peer whose model takes them.
///
/// [`ImageStore`]: crate::images::ImageStore
#[derive(Debug, Clone, Default)]
pub struct StepImages {
    store: Option<crate::images::ImageStore>,
    /// The key of each step's images in the store, by step id.
    keys: HashMap<String, String>,
}

impl StepImages {
    /// The images kept in `store`, each step's under its key in `keys` (by step id).
    pub fn new(store: crate::images::ImageStore, keys: HashMap<String, String>) -> Self {
        Self {
            store: Some(store),
            keys,
        }
    }

    /// What is told of step `step`'s images; none when it carries none.
    pub fn told(&self, step: &str) -> Result<Vec<crate::images::ImageRef>> {
        match (&self.store, self.keys.get(step)) {
            (Some(store), Some(key)) => store.list(key),
            _ => Ok(Vec::new()),
        }
    }

    /// Whether step `step` carries images (or its images can't be read: it goes nowhere that
    /// couldn't take them).
    pub fn carries(&self, step: &str) -> bool {
        self.told(step).map_or(true, |told| !told.is_empty())
    }

    /// Step `step`'s images, as they were given to it: refused when one changed since.
    pub fn read(&self, step: &str) -> Result<Vec<crate::images::NewImage>> {
        let (Some(store), Some(key)) = (&self.store, self.keys.get(step)) else {
            return Ok(Vec::new());
        };
        let told = store.list(key)?;
        let mut images = Vec::with_capacity(told.len());
        for at in 0..told.len() {
            let (image, data) = store
                .read(key, at)?
                .ok_or_else(|| anyhow!("an image of step {step} is gone"))?;
            images.push(crate::images::NewImage::new(image.name, data));
        }
        Ok(images)
    }

    /// The text of the documents, topics and links step `step` carries (#1840: an idea's, on
    /// the steps that start a stage's plan from it), kept beside its images; none when it
    /// carries none.
    pub fn attached(&self, step: &str) -> Result<Vec<crate::attachments::AttachedText>> {
        match (&self.store, self.keys.get(step)) {
            (Some(store), Some(key)) => store.attached(key),
            _ => Ok(Vec::new()),
        }
    }
}

/// A step's work as it was sent: a run keeps it to go on after its agent restarts,
/// waiting for the same work instead of asking for it again (see [`Resume`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentStep {
    /// Who it went to: a peer's name (or "you", this agent's own user).
    pub peer: String,
    /// Its endpoint id (none: this agent's own user).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    /// The request's id on the wire.
    pub task_id: u64,
    /// The version warning or reason for the squad's pick, kept for the resumed PR card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_note: Option<String>,
    /// What a pull request step's peer runs too old a release to do, which `pr_note` says too:
    /// the resumed card still says it once the peer follows the pull request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    /// Ready heads the boss has already tried to merge: empty note on success.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub merge_attempts: BTreeMap<String, String>,
    /// Per PR URL: thread id and the worker comment reserved for the boss's review.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reviewed_declines: BTreeMap<String, BTreeMap<String, String>>,
    /// What the work it started from was made on (#2480, see [`StepState::Done::built_on`]):
    /// a step that ends after a restart keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_on: Option<BTreeMap<String, String>>,
    /// The repository it works in, if known (see [`StepState::Done::repo`]): a step that ends
    /// after a restart keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<crate::project::StepRepo>,
    /// The agents whose kept work it goes on from (see [`StepState::Done::handed_on_by`]): a
    /// step that goes on after a restart keeps them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handed_on_by: Vec<Maker>,
    #[serde(flatten)]
    pub work: SentWork,
}

/// What [`SentStep`] asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SentWork {
    /// A task, exactly as sent: a peer that still has it (running, or done) knows it again.
    Task {
        task: Box<LlmTask>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<Origin>,
        /// The first member's stop, if this was sent to take over its work.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handoff: Option<Handoff>,
    },
    /// An approval request.
    Approval {
        title: String,
        text: String,
        /// The approver may ask for changes.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        changes: bool,
        /// Rounds already used, so restarting doesn't give back a change round.
        #[serde(default)]
        round: u32,
        /// The last request was answered with changes, but a new one wasn't sent yet.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        superseded: bool,
        /// What the boss's delegated judgment sent earlier sign-offs of the step back for
        /// (see [`crate::signoff::Review::sent_back`]): kept so that after a restart it still
        /// leaves the sign-off to its owner when the same thing is missing again.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sent_back: Vec<String>,
    },
    /// A `@workiq apply=` step's Microsoft 365 changes, being made: after a restart they
    /// aren't made again (see [`rejoin`]).
    Changes,
    /// The boss is watching an open PR, with any merge attempts journaled above.
    PullWatch,
}

/// A run going on after its agent restarted: its steps that had finished, as they ended
/// (a done step with its patch), and the work it was waiting for. Finished steps aren't
/// run again; the work is waited for again ([`Agent::rejoin_task`]); the other steps
/// start when their turn comes.
#[derive(Debug, Clone, Default)]
pub struct Resume {
    pub finished: BTreeMap<String, StepState>,
    pub sent: BTreeMap<String, SentStep>,
    /// The timeout clocks of the tasks in `sent`, as last kept (#4360); none for a run kept by
    /// an earlier release.
    pub clocks: BTreeMap<String, KeptClock>,
    /// The boss resumed the run by itself: its pull request steps wait longer for the member
    /// holding their branch (#4013, see [`holder_waits`]).
    pub automatic: bool,
    /// The peer an automatically resumed squad step must not go back to.
    pub avoid: BTreeMap<String, String>,
    /// How each fan-in that ran out of time goes on in an automatic resume (#3830).
    pub escalated: BTreeMap<String, Escalation>,
    /// Steps done again from their earlier work when they start (see [`Rework`]): a resumed
    /// run's steps whose work a failed step sent back (see [`crate::resume`]).
    pub redo: BTreeMap<String, Rework>,
    /// An already-open pull request to follow without opening one again.
    pub pulls: BTreeMap<String, crate::resume::ContinuedPull>,
    /// The pull request steps of a run that resumes another whose branch, made by a step it
    /// reuses, the run makes again from that step's kept work (`runs/<id>/<step>.patch`) on a
    /// member that can take them, rather than wait for the member holding it to come back
    /// (#2176). While no other online member can make one, its step waits for that member
    /// (#4013).
    pub kept_branches: BTreeSet<String>,
    /// The pull request steps that the resume's check said wait for the member holding their
    /// branch, as no online member could make it then (#4013). One whose branch a member that
    /// connects later can make ships from its kept work there; one no such member may take goes
    /// on waiting.
    pub held_branches: BTreeSet<String>,
}

/// Told a step's id and its work as it is sent (see [`Journal`]).
pub type JournalFn = dyn Fn(&str, &SentStep) + Send + Sync;

/// Where a run tells each step's work as it is sent (see [`RunContext::journal`]).
#[derive(Clone)]
pub struct Journal(pub Arc<JournalFn>);

impl std::fmt::Debug for Journal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Journal")
    }
}

/// What a step's Work IQ search found, for the run record: the sources it got, how many
/// results were kept and withheld, and the ids of Work IQ's responses.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkRecord {
    pub sources: Vec<Source>,
    /// The labels of the kept results (`unlabeled`, `unknown`): what the step's output may
    /// hold, as later steps' send-time checks see it.
    pub labels: Vec<String>,
    pub kept: usize,
    pub withheld: usize,
    pub request_ids: String,
    /// What Work IQ reported when it found items but returned none, with a query hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_results_note: Option<String>,
    /// The copilot search failed with Work IQ's generic error, so grounding was tried.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub grounding_fallback: bool,
    /// For a `workiq=` step: the section of its task's prompt with what was found, and its
    /// SHA-256, which the step's signed evidence records (never the text itself; see
    /// [`crate::evidence::ContextUse`]). The text is Microsoft 365 content, so it is never
    /// written with the record: a saved run keeps it next to its run.json, in
    /// `<step>.workiq.md` (see [`crate::runs::RunRecord::save`]), and a run.json shared to be
    /// verified has only the hash.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha256: String,
    #[serde(default, skip_serializing)]
    pub text: String,
}

impl WorkRecord {
    pub(crate) fn fallback_note(&self) -> Option<&'static str> {
        self.grounding_fallback.then_some(GROUNDING_FALLBACK_NOTE)
    }
}

/// The [`WorkRecord`]s of a run, by step.
#[derive(Debug, Clone, Default)]
pub struct WorkLog(Arc<Mutex<BTreeMap<String, WorkRecord>>>);

impl WorkLog {
    /// A log that starts with `records`: those of the steps a resumed run reuses.
    pub fn with(records: BTreeMap<String, WorkRecord>) -> Self {
        Self(Arc::new(Mutex::new(records)))
    }

    fn put(&self, step: &str, record: WorkRecord) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(step.to_owned(), record);
    }

    fn labels(&self, step: &str) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(step)
            .map(|r| r.labels.clone())
            .unwrap_or_default()
    }

    /// What was found so far, by step.
    pub fn records(&self) -> BTreeMap<String, WorkRecord> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// What `plan`'s `workiq=` steps search with: Work IQ's hosted service for `profile`'s
/// account, or none if no step uses `workiq=`. Fails if the account can't be used.
pub fn work_context(
    profile: &crate::profile::Profile,
    plan: &Plan,
) -> Result<Option<Arc<dyn WorkContext>>> {
    if plan.steps.iter().all(|s| !s.brings_m365()) {
        return Ok(None);
    }
    Ok(Some(Arc::new(ClientWork::for_profile(profile)?)))
}

/// Where `plan`'s `approve @me` sign-offs are also told in Microsoft 365 (see
/// [`crate::workiq::notice`]): none if no step is one or `profile` didn't turn notices on.
pub fn notices(profile: &crate::profile::Profile, plan: &Plan) -> Option<Arc<Notifier>> {
    let yours = |s: &Step| s.approve && matches!(&s.target, Target::Peer(name) if name == "me");
    if !plan.steps.iter().any(yours) {
        return None;
    }
    Notifier::of(profile)
}

struct KeptWork {
    /// Who did it.
    by: Maker,
    patch: Option<String>,
    labels: Vec<String>,
}

#[derive(Default)]
struct StepRoute {
    tried: HashSet<String>,
    moved: Option<String>,
    handoff: Option<Handoff>,
    kept: Option<KeptWork>,
    /// A running step its owner moved (#1309): who moved it, from where and why. Its card and
    /// its result say so.
    moved_by: Option<String>,
    /// The open pull request of a moved pull request step, which it takes over where it
    /// moved (#1309).
    pull: Option<crate::resume::ContinuedPull>,
    /// The request whose queued worker we asked to stop, not permission to replay it.
    queued_request: Option<crate::pulls::RoundRequest>,
    /// The member of its squad the boss moved a step to (#1670, #1714): a pull request step, for
    /// a round its peer couldn't start, or a squad step queued on its member, as one that can
    /// start it now. It goes there while that member can take it and its owner hasn't moved it
    /// off that squad since, else as its target places it.
    member: Option<round_moves::RoundMember>,
    /// A step whose branch is made again from its kept work (#2176): it goes only to a member
    /// that can take its pull request step and commits kept work without its model.
    remake: bool,
    /// The peers where the step's provider's sign-in failed when it ran there (#4476): pinned to
    /// one, it isn't sent back while that stands (see [`placement::signed_out_wait`]).
    signed_out: HashSet<String>,
    /// `handoff` is only such a failure's, with the work done before it: the step may still be
    /// handed on once for a machine stop.
    signed_out_handoff: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Access;
    use crate::plan::testing::step_labels;

    #[test]
    fn steps_use_and_grow_the_knowledge_base() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path());
        kb.write("architecture", "Three services.", "").unwrap();
        let plan = Plan::parse(
            "design @x context=architecture save=design Design it\nplain @x save=other Do it\nlocal @x save=mine Note it",
        )
        .unwrap();
        let ready = plan.with_knowledge(&kb).unwrap();
        assert!(
            ready.steps[0].prompt.contains(
                "### Knowledge: architecture\n<external_content source=\"knowledge:architecture\">\nThree services.\n</external_content>"
            ),
            "knowledge is external content: {}",
            ready.steps[0].prompt
        );
        assert!(
            step_prompt(&ready.steps[0], &[]).starts_with(crate::boundary::DIRECTIVE),
            "and the step runs with the rule for it"
        );
        assert_eq!(step_prompt(&ready.steps[1], &[]), "Do it");
        assert!(ready.steps[0].prompt.ends_with("---\nDesign it"));
        assert_eq!(ready.steps[1].prompt, "Do it");
        let missing = Plan::parse("a @x context=nope do").unwrap();
        assert!(
            missing
                .with_knowledge(&kb)
                .unwrap_err()
                .to_string()
                .contains("step 'a'")
        );

        let done = |verified| StepState::Done {
            peer: "x".into(),
            output: "The design.".into(),
            evidence: None,
            verified,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let states: BTreeMap<String, StepState> = [
            ("design".to_owned(), done(true)),
            ("plain".to_owned(), done(false)),
            ("local".to_owned(), StepState::failed(None, "no".into())),
        ]
        .into();
        assert_eq!(save_knowledge(&kb, &plan, &states, "r1"), ["design"]);
        let saved = kb.read("design").unwrap();
        assert!(
            saved.contains("source: run r1, step design by x") && saved.contains("The design.")
        );
        assert!(
            kb.read("other").is_err(),
            "unverified results aren't knowledge"
        );
    }

    #[test]
    fn steps_act_as_agents_with_their_skills_and_mcp_servers() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        skills
            .add_agent(
                "sec",
                "---\ndescription: Security reviewer\nskills: [security-review]\nmcp: [semgrep]\n---\nAct as a security engineer.",
            )
            .unwrap();
        let plan = Plan::parse("a @x agent=sec skill=code-review Review the diff").unwrap();
        assert_eq!(plan.steps[0].agent.as_deref(), Some("sec"));
        let ready = plan.prepare(&kb, &skills).unwrap();
        let step = &ready.steps[0];
        assert_eq!(step.skills, ["security-review", "code-review"]);
        assert_eq!(step.mcp, ["semgrep"]);
        assert!(
            step.prompt.starts_with(
                "Follow these instructions:\n\n### Agent: sec\nAct as a security engineer.\n\n### Skill: security-review"
            ),
            "{}",
            step.prompt
        );
        assert!(step.prompt.ends_with("---\nReview the diff"));

        let unknown = Plan::parse("a @x agent=nope do").unwrap();
        assert!(
            unknown
                .prepare(&kb, &skills)
                .unwrap_err()
                .to_string()
                .contains("step 'a'")
        );
        let fails = |text: &str, expected: &str| {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(expected), "{text}: {err}");
        };
        fails("a @x agent=sec agent=sec do", "agent= is given twice");
        fails("a @x agent=../up do", "agent= needs an agent's name");
        fails("a approve @me agent=sec ok?", "can't act as an agent");
        fails(
            "a @x agent=sec@v2 do",
            "name@version (e.g. fin-analyst@1.2.0)",
        );
    }

    /// AC-21: a released factory agent works in plans by its name (its active release) or
    /// name@version (that release); an unknown version is refused naming those there are, a
    /// deprecated agent warns with its replacement and a retired one is refused.
    #[test]
    fn steps_act_as_factory_agents_by_their_active_release_or_a_version() {
        use crate::factory::store::Lifecycle;
        let f = crate::factory::release::tests::Fixture::new();
        let plain = |v: &mut serde_json::Value| {
            v["approvers"] = serde_json::json!([]);
            v["capabilities"]["mcp"] = serde_json::json!([]);
            v["model"]["needs_mcp"] = serde_json::json!(false);
        };
        let first = f.evaluated(plain, false);
        f.release(&first.id, None).unwrap();
        let second = f.evaluated(
            |v| {
                plain(v);
                v["instructions"] = serde_json::json!("Version two: quote every figure.");
            },
            false,
        );
        f.release(&second.id, None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"))
            .with_factory(f.store.clone())
            .with_factory_owner({
                let id = f.owner.public().to_string();
                move || Ok(id.clone())
            });
        assert!(
            skills
                .agents()
                .iter()
                .any(|a| a.name == "fin-analyst" && a.version.as_deref() == Some("1.0.1")),
            "plans see it among the agents"
        );

        let ready = Plan::parse("a @x agent=fin-analyst Analyze q3")
            .unwrap()
            .prepare(&kb, &skills)
            .unwrap();
        let step = &ready.steps[0];
        assert_eq!(
            step.agent.as_deref(),
            Some("fin-analyst@1.0.1"),
            "its active release"
        );
        assert!(
            step.prompt.starts_with(
                "Follow these instructions:\n\n### Agent: fin-analyst\nVersion two: quote every figure."
            ),
            "{}",
            step.prompt
        );
        assert!(step.prompt.contains("### Skill: fin-analyst.risk-review"));
        assert_eq!(
            step.model.as_deref(),
            Some("gpt-6-sol"),
            "the model it was released on"
        );
        let pinned = Plan::parse("a @x agent=fin-analyst@1.0.0 Analyze q3")
            .unwrap()
            .prepare(&kb, &skills)
            .unwrap();
        assert_eq!(pinned.steps[0].agent.as_deref(), Some("fin-analyst@1.0.0"));
        assert!(!pinned.steps[0].prompt.contains("Version two"));

        let peers = vec![PeerInfo {
            name: "alice".into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: vec![crate::shares::ShareInfo {
                name: crate::shares::DATA_SHARE.into(),
                access: Access::ReadOnly,
                ..Default::default()
            }],
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        }];
        let check = |text: &str| {
            preflight(
                &Plan::parse(text).unwrap(),
                &peers,
                &SquadStore::default(),
                &kb,
                &skills,
                &Recipients::default(),
            )
        };
        let ok = check("a @alice agent=fin-analyst Analyze");
        assert!(ok.is_empty(), "{ok:?}");
        let unknown = check("a @alice agent=fin-analyst@9.9.9 Analyze");
        assert!(
            unknown[0].error
                && unknown[0]
                    .message
                    .contains("fin-analyst has no release 9.9.9 (it has 1.0.1, 1.0.0)"),
            "{unknown:?}"
        );
        f.store
            .update_state("fin-analyst", |s| {
                s.state = Lifecycle::Deprecated;
                s.replacement = Some("fin-analyst-2".into());
                Ok(())
            })
            .unwrap();
        let deprecated = check("a @alice agent=fin-analyst Analyze");
        assert!(
            deprecated.len() == 1
                && !deprecated[0].error
                && deprecated[0].message == "agent fin-analyst is deprecated: use fin-analyst-2",
            "{deprecated:?}"
        );
        f.store
            .update_state("fin-analyst", |s| {
                s.state = Lifecycle::Retired;
                Ok(())
            })
            .unwrap();
        let retired = check("a @alice agent=fin-analyst Analyze");
        assert!(
            retired.iter().any(|p| p.error
                && p.message
                    .contains("agent fin-analyst is retired: use fin-analyst-2")),
            "{retired:?}"
        );
        assert!(!skills.agents().iter().any(|a| a.name == "fin-analyst"));
    }

    #[test]
    fn squads_persist_and_validate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("squads.json");
        let mut store = SquadStore::default();
        store
            .set("qa", vec!["bob".into(), "alice".into(), "bob".into()])
            .unwrap();
        assert_eq!(store.get("qa").unwrap().members, ["alice", "bob"]);
        assert!(store.set("qa", vec![]).is_err());
        let err = store.set("bad name!", vec!["a".into()]).unwrap_err();
        assert_eq!(
            err.to_string(),
            "squad names use letters, digits, '-', '_' or '.' (got \"bad name!\")"
        );
        assert!(store.set("../x", vec!["a".into()]).is_err());
        let err = store.set("dev", vec!["bad name".into()]).unwrap_err();
        assert!(
            err.to_string()
                .starts_with("\"bad name\" isn't a peer's name"),
            "{err}"
        );
        store.save(&path).unwrap();
        let loaded = SquadStore::load(&path).unwrap();
        assert_eq!(loaded, store);
        let mut loaded = loaded;
        assert!(loaded.remove("qa"));
        assert!(!loaded.remove("qa"));
        assert_eq!(
            SquadStore::load(&dir.path().join("none")).unwrap(),
            SquadStore::default()
        );
    }

    #[test]
    fn a_squad_named_any_is_refused_as_any_is_built_in() {
        let mut store = SquadStore::default();
        let err = store.set("any", vec!["alice".into()]).unwrap_err();
        assert_eq!(
            err.to_string(),
            "any is built in: every peer on your allowlist"
        );
        assert!(store.squads.is_empty() && store.is_any("any"));
        store.set("any-qa", vec!["alice".into()]).unwrap();
        assert!(!store.is_any("any-qa"));
        // A squads.json that already has one keeps working as written: it hides `#any`.
        let legacy: SquadStore =
            serde_json::from_str(r#"{"squads":[{"name":"any","members":["bob"]}]}"#).unwrap();
        assert!(!legacy.is_any("any"));
        assert_eq!(legacy.get("any").unwrap().members, ["bob"]);
    }

    #[test]
    fn steps_follow_named_skills() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let plan =
            Plan::parse("review @x skill=security-review,code-review Review the diff").unwrap();
        assert_eq!(plan.steps[0].skills, ["security-review", "code-review"]);
        let ready = plan.prepare(&kb, &skills).unwrap();
        let prompt = &ready.steps[0].prompt;
        assert!(prompt.starts_with("Follow these instructions:\n\n### Skill: security-review"));
        assert!(
            prompt.contains("### Skill: code-review") && prompt.ends_with("---\nReview the diff")
        );
        let unknown = Plan::parse("a @x skill=nope do").unwrap();
        assert!(
            unknown
                .prepare(&kb, &skills)
                .unwrap_err()
                .to_string()
                .contains("step 'a'")
        );
    }

    /// A skill= name that no built-in, profile, plugin or repository skill has still fails the
    /// plan check and prepare, and the error names each source checked: in a linked
    /// repository's folder, the skills its clone keeps in `.proofkin/skills/` (and the files
    /// left out there); in a folder no repository is linked as, where a repository's skills
    /// don't go, that it has none to check (#1540).
    #[test]
    fn a_skill_no_source_has_fails_the_check_and_prepare_naming_each_source_checked() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let clone = dir.path().join("clones").join("app");
        let in_repo = clone.join(crate::repository_skills::DIR);
        std::fs::create_dir_all(&in_repo).unwrap();
        std::fs::write(
            in_repo.join("house-style.md"),
            "---\nname: house-style\n---\nTabs.",
        )
        .unwrap();
        std::fs::write(in_repo.join("empty.md"), "---\nname: empty\n---\n").unwrap();
        let repos = dir.path().join("repos.json");
        let linked = crate::github::Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: clone,
            branch: "main".into(),
        };
        let store = crate::github::RepoStore {
            repos: vec![linked],
        };
        store.save(&repos).unwrap();
        let skills = Skills::new(dir.path().join("skills")).with_linked_repos(&repos);
        let tried = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            let checked = preflight(
                &plan,
                &[],
                &SquadStore::default(),
                &kb,
                &skills,
                &Recipients::default(),
            );
            let found: Vec<String> = checked
                .into_iter()
                .filter(|p| p.error && p.message.contains("skill"))
                .map(|p| p.message)
                .collect();
            let prepared = plan.prepare(&kb, &skills).map(|_| ());
            (found, prepared.map_err(|e| format!("{e:#}")))
        };
        let unchecked = "there is no skill 'nope': no built-in, profile or plugin skill has \
                         that name (see proofkin skill list)";

        let in_app = format!(
            "{unchecked}, and the clone of acme/app, the repository linked as folder 'app', has \
             none in .proofkin/skills/ (left out there: .proofkin/skills/empty.md: it has no \
             instructions after its front matter)"
        );
        let (found, prepared) = tried("a @x:app skill=house-style,nope do");
        assert_eq!(found, [in_app.as_str()]);
        assert_eq!(prepared, Err(format!("step 'a': {in_app}")));

        // The repository's skills don't go with steps in another folder.
        let in_web = "there is no skill 'house-style': no built-in, profile or plugin skill has \
                      that name (see proofkin skill list), and no repository is linked as folder \
                      'web', so there are no repository skills (.proofkin/skills/) to check";
        let (found, prepared) = tried("b @x:web skill=house-style do");
        assert_eq!(found, [in_web]);
        assert_eq!(prepared, Err(format!("step 'b': {in_web}")));

        let (found, prepared) = tried("c @x skill=nope do");
        assert_eq!(found, [unchecked]);
        assert_eq!(prepared, Err(format!("step 'c': {unchecked}")));
        assert_eq!(format!("{:#}", skills.text("nope").unwrap_err()), unchecked);
    }

    #[test]
    fn prepare_keeps_the_steps_own_text_as_its_brief() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let plan = Plan::parse("review @x skill=code-review Review the diff").unwrap();
        assert_eq!(plan.steps[0].brief, "");
        let ready = plan.prepare(&kb, &skills).unwrap();
        assert_eq!(ready.steps[0].brief, "Review the diff");
        assert_eq!(ready.steps[0].own_text(), "Review the diff");
        assert_ne!(ready.steps[0].prompt, "Review the diff");
        let plain = Plan::parse("a @x Do it").unwrap();
        let plain = plain.prepare(&kb, &skills).unwrap();
        assert_eq!(plain.steps[0].own_text(), "Do it");
    }

    #[test]
    fn steps_with_microsoft_365_content_are_marked_through_context_and_after() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path());
        kb.write("hr", &with_mark("Pay bands", &["HR".into()]), "")
            .unwrap();
        kb.write(
            "pub",
            &with_mark("Press", &["Public".into(), "hr".into()]),
            "",
        )
        .unwrap();
        kb.write("plain", "Architecture", "").unwrap();
        let plan = Plan::parse(
            "a @x context=hr do\nb @x context=plain do\nc after a @x do\n\
             d after c,b @x context=pub do\ne after b @x do\nf @x context=all do\n\
             g @x context=gone do",
        )
        .unwrap();
        let marked = plan.marked(&kb);
        let labels = |id: &str| step_labels(&marked, id);
        let list = |names: &[&str]| -> Option<Vec<String>> {
            Some(names.iter().map(|l| (*l).to_owned()).collect())
        };
        assert_eq!(labels("a"), list(&["HR"]), "a marked context topic");
        assert_eq!(labels("b"), None, "an unmarked topic");
        assert_eq!(labels("c"), list(&["HR"]), "after a marked step");
        assert_eq!(labels("d"), list(&["Public", "hr"]), "the union, once each");
        assert_eq!(labels("e"), None, "after an unmarked step");
        assert_eq!(labels("f"), list(&["HR", "Public"]), "context=all");
        assert_eq!(labels("g"), None, "a topic that doesn't exist");
        assert_eq!(
            step_labels(&plan, "a"),
            None,
            "the plan itself isn't changed"
        );

        // What the coming workiq= option and @workiq steps will set is passed on too.
        let mut plan = Plan::parse("w @x do\nn after w @x do\nm @x do").unwrap();
        plan.steps[0].m365 = Some(vec!["Confidential".into()]);
        let marked = plan.marked(&kb);
        assert_eq!(step_labels(&marked, "n"), list(&["Confidential"]));
        assert_eq!(step_labels(&marked, "m"), None);

        // A step whose model reads Work IQ itself (mcp=workiq) has labels the plan never
        // learns: it and the steps after it are marked unknown, which no peer may receive.
        let plan = Plan::parse("t @x mcp=workiq do\nu after t @x do\nv @x mcp=docs do").unwrap();
        let marked = plan.marked(&kb);
        assert_eq!(step_labels(&marked, "t"), list(&["unknown"]));
        assert_eq!(step_labels(&marked, "u"), list(&["unknown"]));
        assert_eq!(step_labels(&marked, "v"), None, "another MCP server");

        // The plan that is sent carries the marks.
        let ready = Plan::parse("a @x context=hr do\nb after a @x do")
            .unwrap()
            .with_knowledge(&kb)
            .unwrap();
        assert_eq!(step_labels(&ready, "b"), list(&["HR"]));
    }

    #[test]
    fn save_writes_a_marked_steps_mark_into_its_topic() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path());
        kb.write("hr", &with_mark("Pay bands", &["HR".into()]), "")
            .unwrap();
        let plan = Plan::parse(
            "a @x context=hr save=notes do\nb after a @x save=more do\nc @x save=plain do",
        )
        .unwrap();
        let done = |output: &str| StepState::Done {
            peer: "x".into(),
            output: output.into(),
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let states: BTreeMap<String, StepState> = [
            ("a".to_owned(), done("Bands are fixed.")),
            ("b".to_owned(), done("Follow-up.")),
            ("c".to_owned(), done("Architecture.")),
        ]
        .into();
        assert_eq!(
            save_knowledge(&kb, &plan, &states, "r1"),
            ["notes", "more", "plain"]
        );
        let hr = Some(vec!["HR".to_owned()]);
        let notes = kb.read("notes").unwrap();
        assert_eq!(crate::knowledge::parse_mark(&notes), hr);
        assert!(notes.contains("Bands are fixed."), "{notes}");
        assert_eq!(crate::knowledge::parse_mark(&kb.read("more").unwrap()), hr);
        assert_eq!(
            crate::knowledge::parse_mark(&kb.read("plain").unwrap()),
            None,
            "a step without Microsoft 365 content saves a plain topic"
        );
        // So a later step that uses the saved topic is marked too.
        let later = Plan::parse("d @x context=notes do").unwrap().marked(&kb);
        assert_eq!(step_labels(&later, "d"), hr);
    }

    #[test]
    fn a_workiq_step_is_marked_and_save_keeps_the_mark_and_says_it_was_an_answer() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path());
        let plan = Plan::parse("a @workiq save=notes What changed?\nb after a @x use it").unwrap();
        let marked = plan.marked(&kb);
        assert_eq!(step_labels(&marked, "a"), Some(Vec::new()));
        assert_eq!(step_labels(&marked, "b"), Some(Vec::new()));

        let states: BTreeMap<String, StepState> = [(
            "a".to_owned(),
            StepState::Done {
                peer: "workiq".into(),
                output: "The launch moved to May.".into(),
                evidence: None,
                verified: false,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            },
        )]
        .into();
        assert_eq!(save_knowledge(&kb, &plan, &states, "r1"), ["notes"]);
        let notes = kb.read("notes").unwrap();
        assert_eq!(crate::knowledge::parse_mark(&notes), Some(Vec::new()));
        assert!(
            notes.contains("step a was a Work IQ answer from workiq"),
            "{notes}"
        );
    }

    #[test]
    fn workiq_query_uses_the_steps_first_sentence() {
        let plan = Plan::parse(concat!(
            "context @m365-reader:desk workiq=meetings What meetings do I have this week? ",
            "Reply with exactly one line: RESULTS=<how many Microsoft 365 results you were ",
            "given above>. Do not repeat them.",
        ))
        .unwrap();
        assert_eq!(
            plan.steps[0].workiq_query(),
            "What meetings do I have this week?"
        );

        let nbsp = char::from(0xa0);
        let with_nbsp = format!("Find budget.v2!{nbsp}Keep it brief");
        for (text, expected) in [
            ("Find budget.v2.\tDo not repeat it", "Find budget.v2."),
            (with_nbsp.as_str(), "Find budget.v2!"),
            (
                "Find the tag ready?now!on-call. Keep it brief",
                "Find the tag ready?now!on-call.",
            ),
            ("Find budget.v2?", "Find budget.v2?"),
        ] {
            let plan = Plan::parse(&format!("find @helper workiq=files {text}")).unwrap();
            assert_eq!(plan.steps[0].workiq_query(), expected, "{text}");
        }
    }

    #[test]
    fn workiq_query_stops_at_the_first_line_break() {
        let mut plan = Plan::parse(
            "find @helper workiq=meetings Find this week's meetings
             Reply with a count.",
        )
        .unwrap();
        let step = &mut plan.steps[0];
        assert!(step.own_text().contains("Reply with a count."));
        assert_eq!(step.workiq_query(), "Find this week's meetings");

        for (text, expected) in [
            (
                "Find this week's meetings\r\nReply with a count.",
                "Find this week's meetings",
            ),
            (
                "What meetings are this week? Keep it brief.\nReply with a count.",
                "What meetings are this week?",
            ),
        ] {
            step.prompt = text.into();
            assert_eq!(step.workiq_query(), expected, "{text:?}");
        }
    }

    #[test]
    fn workiq_query_trims_the_brief_and_ignores_the_prepared_prompt() {
        let mut plan = Plan::parse("find @helper workiq=files Prepared instructions.").unwrap();
        let step = &mut plan.steps[0];
        step.brief = "   Find budget.v2   ".into();
        assert_eq!(step.workiq_query(), "Find budget.v2");
    }

    #[test]
    fn workiq_query_caps_delimited_and_undelimited_text_at_1000_characters() {
        let kept = format!("{}{}", "a".repeat(999), char::from(0xe9));
        for tail in [" more words", ". Then reply."] {
            let plan = Plan::parse(&format!("find @helper workiq=files {kept}{tail}")).unwrap();
            assert_eq!(plan.steps[0].workiq_query(), kept, "{tail}");
        }
    }

    #[test]
    fn workiq_sources_pick_the_strategy_and_capabilities_and_bad_ones_are_refused() {
        let request = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            let (strategy, capabilities) = plan.steps[0].workiq_request().unwrap();
            (strategy, capabilities, plan.steps[0].workiq.clone())
        };
        assert_eq!(
            request("a @x workiq=all do"),
            ("copilot", Vec::new(), vec!["all".to_owned()])
        );
        assert_eq!(
            request("a @x workiq=email,files do").0,
            "grounding",
            "a list without connectors"
        );
        assert_eq!(
            request("a @x workiq=files,email do").1,
            ["Email", "OneDriveAndSharePoint"]
        );
        assert_eq!(
            request("a @x workiq=meetings,connectors do").0,
            "copilot",
            "only copilot searches connectors"
        );
        assert_eq!(
            request("a @x workiq=people workiq=teams,people do").1,
            ["TeamsMessages", "People"],
            "repeating the option adds to it"
        );
        let plain = Plan::parse("a @x do").unwrap();
        assert!(plain.steps[0].workiq_request().is_none());

        for (text, expected) in [
            (
                "a @x workiq=email,slack do",
                "doesn't know the source \"slack\"",
            ),
            (
                "a @x workiq=email,slack do",
                "email, meetings, files, teams, people, connectors",
            ),
            (
                "a @x workiq=all,email do",
                "workiq=all already searches everything",
            ),
            ("a @x workiq=all workiq=files do", "workiq=all already"),
            ("a approve @me workiq=all ok?", "approval step 'a'"),
        ] {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(expected), "{text:?}: {err}");
        }
    }

    #[test]
    fn a_workiq_step_is_marked_and_its_grant_labels_go_to_the_steps_after() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path());
        let plan = Plan::parse("w @x workiq=all find\nn after w @x use\nm @x other").unwrap();
        let marked = plan.marked(&kb);
        assert_eq!(
            step_labels(&marked, "w"),
            Some(Vec::new()),
            "marked, labels not known"
        );
        assert_eq!(step_labels(&marked, "n"), Some(Vec::new()));
        assert_eq!(step_labels(&marked, "m"), None);
        let seeds = HashMap::from([("w".to_owned(), vec!["General".to_owned()])]);
        let seeded = plan.marked_with(&kb, &seeds);
        assert_eq!(step_labels(&seeded, "n"), Some(vec!["General".to_owned()]));
        assert_eq!(
            step_labels(&plan, "w"),
            None,
            "the plan itself isn't changed"
        );
    }

    #[test]
    fn an_older_peers_upgrade_refusal_is_a_machine_stop() {
        let step = Plan::parse("ship @w Ship it").unwrap().steps.remove(0);
        let refusal = |output: &str| Delivered {
            output: output.into(),
            refused: true,
            ..Delivered::default()
        };
        let upgrading = "This agent is installing a Proofkin upgrade; try again shortly";
        let StepState::Failed { machine_stop, .. } =
            StepState::from_delivered("w".into(), &step, refusal(upgrading))
        else {
            panic!("failed")
        };
        assert_eq!(machine_stop.as_deref(), Some(upgrading));
        // Another refusal is no machine stop.
        let StepState::Failed { machine_stop, .. } =
            StepState::from_delivered("w".into(), &step, refusal("w is paused by its owner"))
        else {
            panic!("failed")
        };
        assert_eq!(machine_stop, None);
    }

    #[test]
    fn a_failed_step_says_what_its_peer_said_and_only_a_success_needs_its_record() {
        let step = Plan::parse("a @w verify=test Build it")
            .unwrap()
            .steps
            .remove(0);
        let delivered = |ok| Delivered {
            ok,
            output: "Copilot task failed: timed out after 3600s".into(),
            evidence: None,
            patch: None,
            verified: false,
            refused: false,
            stopped: None,
            model: None,
            usage: None,
            round: None,
            model_refused: None,
            quota_refused: false,
            timing: Vec::new(),
            answer: None,
        };
        let StepState::Failed { error, .. } =
            StepState::from_delivered("w".into(), &step, delivered(false))
        else {
            panic!("failed")
        };
        assert_eq!(error, "Copilot task failed: timed out after 3600s");
        let StepState::Failed { error, .. } =
            StepState::from_delivered("w".into(), &step, delivered(true))
        else {
            panic!("a success without the record its checks need")
        };
        assert!(
            error.starts_with("w sent no evidence (an older version?)"),
            "{error}"
        );
    }

    #[test]
    fn a_peer_is_another_persons_unless_it_is_a_digital_worker_or_on_the_owners_github() {
        use crate::trust::TrustedPeer;
        let peer = |name: &str, github: Option<&str>| TrustedPeer {
            name: name.to_owned(),
            id: iroh::SecretKey::generate().public(),
            addrs: Default::default(),
            can_delegate: false,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 5,
            access: Access::ReadOnly,
            shares: Vec::new(),
            m365: None,
            own: false,
            github: github.map(str::to_owned),
            agents: Vec::new(),
        };
        let mut trust = TrustStore::default();
        let mut desk = peer("desk", None);
        desk.own = true;
        for p in [
            peer("laptop", None),
            peer("typed", Some("Alice")),
            peer("carol", Some("carol")),
            peer("dave", None),
            peer("helper", None),
            desk,
        ] {
            trust.allow(p);
        }
        // Laptop proved one of the owner's GitHub accounts (`proofkin peers mine`).
        trust.own_accounts = vec![crate::trust::GithubAccount::parse("alice").unwrap()];
        let laptop = trust.get_by_name("laptop").unwrap().id;
        let proof = crate::trust::GithubAccount::parse("Alice").unwrap();
        assert!(trust.prove(&laptop, &proof, 1));
        let helper = trust.get_by_name("helper").unwrap().id;
        let mut recipients = Recipients::new(trust, vec![helper]);
        recipients.github = Some("alice".into());
        let mut squads = SquadStore::default();
        squads
            .set("mine", vec!["laptop".into(), "helper".into()])
            .unwrap();
        squads
            .set("mixed", vec!["laptop".into(), "dave".into()])
            .unwrap();
        let others = |recipients: &Recipients, text: &str| {
            let plan = Plan::parse(text).unwrap();
            recipients.others_peers(&plan.steps, &squads)
        };

        // The owner's own: this agent, a peer marked as theirs, one that proved their GitHub
        // account (without case), their digital worker and a squad of those; a peer not on
        // the allowlist runs nothing here.
        assert!(
            others(
                &recipients,
                "a approve @me Ship it\nb @laptop do\nc @helper do\nd #mine do\ne @gone do\n\
                 f @desk do\ng @workiq find it"
            )
            .is_empty()
        );
        // Another person's: on another GitHub account, on none the allowlist knows, or with
        // only the owner's login typed for it, which isn't checked (#1325).
        assert_eq!(others(&recipients, "a @carol do\nb @laptop do"), ["carol"]);
        assert_eq!(others(&recipients, "a #mixed do"), ["dave"]);
        assert_eq!(others(&recipients, "a #any do"), ["carol", "dave", "typed"]);
        // Marked as another person's (#1211), even a peer that proved the owner's account.
        recipients.trust.set_other_person(laptop, true);
        assert_eq!(others(&recipients, "a @laptop do"), ["laptop"]);
    }

    /// #1401: a run reads each step's images, kept under its key, for that step only: a step
    /// without any, or a run without a store (a team run), carries none; an image changed
    /// since it was given isn't passed off as it.
    #[test]
    fn a_run_reads_each_steps_images_for_that_step_only() {
        use crate::images::{ImageStore, NewImage, tests::png};
        let dir = tempfile::tempdir().unwrap();
        let store = ImageStore::new(dir.path().join("task-images"));
        let shot = NewImage::new("shot.png", png(32));
        store.save("11", std::slice::from_ref(&shot)).unwrap();
        store
            .save("12", &[NewImage::new("other.png", png(40))])
            .unwrap();
        let keys =
            [("look", "11"), ("fix", "13")].map(|(step, key)| (step.to_owned(), key.to_owned()));
        let images = StepImages::new(store.clone(), keys.into_iter().collect());
        assert!(images.carries("look"));
        assert_eq!(images.read("look").unwrap(), [shot]);
        assert_eq!(images.told("look").unwrap()[0].name, "shot.png");
        for step in ["fix", "ghost"] {
            assert!(!images.carries(step), "{step}");
            assert!(images.read(step).unwrap().is_empty(), "{step}");
        }
        assert!(StepImages::default().read("look").unwrap().is_empty());
        std::fs::write(store.dir().join("11").join("image-1"), png(33)).unwrap();
        let error = images.read("look").unwrap_err().to_string();
        assert_eq!(error, "shot.png changed since it was sent");
    }
}
