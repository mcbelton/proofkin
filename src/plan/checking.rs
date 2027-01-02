//! The plan check ([`preflight`]): what would keep a plan from running, or make it run
//! otherwise than meant, found before anything runs, with the fixes the web UI offers.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

use iroh::EndpointId;
use serde::Serialize;

use super::finished_runs::base_patch;
use super::holder_waits::{Holder, Presence, holder_of};
use super::network::network_instruction;
use super::parsing::{
    TODO_CLAIM, TODO_TASK, is_option, timeout_text, with_agent, without_code_spans,
};
use super::pull_requests::{PullRequestRoutes, reviewer_problems};
use super::role_times::{self, History};
use super::{
    ANY_SQUAD, ClaimDef, Plan, Recipients, SquadStore, Step, StepState, Target, ancestors,
};
use crate::agent::{PauseSource, PeerInfo, PeerPaused};
use crate::device::Management;
use crate::knowledge::{KnowledgeBase, check_topics, union_labels};
use crate::llm::Provider;
use crate::owner_keeps::Settings;
use crate::repo_account::RepoHost;
use crate::shares::ShareInfo;
use crate::skills::Skills;
use crate::workiq::content::Audience;

/// A problem `preflight` found: errors stop the plan from running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub step: Option<String>,
    /// The claim it is about, if any (the plan builder shows it there).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim: Option<String>,
    /// What kind of problem it is, for the plan builder, which says some of them on
    /// the field itself: `todo-task`, `todo-claim`, `unchecked-claim`, `unproven-claim`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
    pub error: bool,
    /// A note for the reader, below the warnings, that asks nothing of the plan (#2034): the
    /// web UI shows it as an info line, collapsed until opened.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub info: bool,
    pub message: String,
    /// What it rests on, member by member, such as their IDs and the commands that would
    /// change it: the web UI folds them under the message.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
    /// Changes to the plan that resolve it, which the web UI offers as buttons.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fixes: Vec<Fix>,
}

impl Problem {
    /// Adds `more` to `problems`, but what one of them already says of the whole plan: a
    /// project's repository on two hosts is an error of its run's tracker, and a warning of the
    /// project's (#4183). Said as both, it is an error.
    pub(crate) fn add_new(problems: &mut Vec<Problem>, more: Vec<Problem>) {
        for problem in more {
            let said = problems.iter_mut().find(|p| {
                p.step.is_none() && problem.step.is_none() && p.message == problem.message
            });
            match said {
                Some(said) => said.error |= problem.error,
                None => problems.push(problem),
            }
        }
    }
}

/// A change to the plan that resolves a problem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fix {
    /// What it does, as its button says.
    pub label: String,
    /// The changes to the plan text, in order (ui/plan-text.js makes them).
    pub edits: Vec<Edit>,
}

/// One change to plan text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Edit {
    /// Adds an option (`claims=C-1`) to a step; a list option adds its values.
    Add { step: String, option: String },
    /// Removes an option's values (`claims=C-1`) from a step.
    Remove { step: String, option: String },
    /// Puts a new line after a step's line.
    AddLine { after: String, line: String },
    /// Sets or removes a plan header.
    SetHeader {
        header: &'static str,
        value: Option<String>,
    },
    /// Adds a header line that a plan may have several of (`wait: plan 175`), unless the plan
    /// has that line already.
    AddHeader { header: &'static str, value: String },
    /// Removes a claim's line.
    RemoveClaim { claim: String },
    /// Sets who runs a step (`#squad:folder`), as its line names them; a squad drops the
    /// fallback squad it had.
    SetTarget { step: String, target: String },
    /// Replaces the whole plan with `text`, if the plan is still `from`, the text the check
    /// read: one edited since keeps the edit, and its new check offers the fix again.
    SetText { from: String, text: String },
}

/// A step name like `base` that `plan` doesn't use yet (base, base-2, ...).
pub(super) fn free_id(plan: &Plan, base: &str) -> String {
    let taken = |id: &str| plan.steps.iter().any(|s| s.id == id);
    if !taken(base) {
        return base.to_owned();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !taken(id))
        .expect("a free name")
}

/// How `step`, which claims `claim` but has no checks, can stop leaving it unverified:
/// let a sign-off prove it instead, or check the step's work with its folder's check.
fn unchecked_fixes(plan: &Plan, peers: &[PeerInfo], step: &Step, claim: &str) -> Vec<Fix> {
    use crate::llm::Access;
    let option = format!("claims={claim}");
    let drop = Edit::Remove {
        step: step.id.clone(),
        option: option.clone(),
    };
    let mut fixes = Vec::new();
    if let Some(s) = plan
        .steps
        .iter()
        .find(|s| s.approve && s.claims.iter().any(|c| c == claim))
    {
        fixes.push(Fix {
            label: format!("Let {} prove {claim}", s.id),
            edits: vec![drop],
        });
    } else if let Some(s) = plan
        .steps
        .iter()
        .find(|s| s.approve && s.after.contains(&step.id))
    {
        fixes.push(Fix {
            label: format!("Let {} prove {claim}", s.id),
            edits: vec![
                drop,
                Edit::Add {
                    step: s.id.clone(),
                    option,
                },
            ],
        });
    } else {
        let id = free_id(plan, "review");
        fixes.push(Fix {
            label: format!("Prove {claim} with your sign-off on {}", step.id),
            edits: vec![
                drop,
                Edit::AddLine {
                    after: step.id.clone(),
                    line: format!(
                        "{id} after {0} approve @me {option} Check the result of {0} and approve it",
                        step.id
                    ),
                },
            ],
        });
    }
    let folder = step.share.as_deref().unwrap_or(crate::shares::DATA_SHARE);
    if let Target::Peer(name) = &step.target
        && let Some(share) = peers
            .iter()
            .find(|p| &p.name == name)
            .and_then(|p| p.shares.iter().find(|s| s.name == folder))
        && share.access >= Access::Full
        && let Some(check) = share.checks.first()
    {
        fixes.push(Fix {
            label: format!("Check {}'s work with the folder's {check} check", step.id),
            edits: vec![Edit::Add {
                step: step.id.clone(),
                option: format!("verify={check}"),
            }],
        });
    }
    fixes
}

/// How `claim`, which no step proves, can be proven by a sign-off, or removed.
fn unproven_fixes(plan: &Plan, claim: &ClaimDef) -> Vec<Fix> {
    let option = format!("claims={}", claim.id);
    let mut fixes = Vec::new();
    if let Some(s) = plan.steps.iter().rev().find(|s| s.approve) {
        fixes.push(Fix {
            label: format!("Let {} prove {}", s.id, claim.id),
            edits: vec![Edit::Add {
                step: s.id.clone(),
                option,
            }],
        });
    } else if let Some(last) = plan.steps.last() {
        let id = free_id(plan, "review");
        fixes.push(Fix {
            label: format!("Prove {} with your sign-off", claim.id),
            edits: vec![Edit::AddLine {
                after: last.id.clone(),
                line: format!(
                    "{id} after {} approve @me {option} Approve if {} holds: {}",
                    last.id, claim.id, claim.text
                ),
            }],
        });
    }
    fixes.push(Fix {
        label: format!("Remove claim {}", claim.id),
        edits: vec![Edit::RemoveClaim {
            claim: claim.id.clone(),
        }],
    });
    fixes
}

/// What the check says of each path `step` asks to change that no task may change wherever it
/// runs (#2300), with the policy's reason ([`crate::llm::policy::change_refusal`]): a credential
/// file, tool configuration that could run code, or a path outside its folder. The paths are
/// counted as the overlap warnings count a step's files ([`super::waits::files_changed`]), so
/// one it names after "Read first:", "Follow" or "see" is only read, one it says not to change
/// isn't counted, and a file in a repository's `.proofkin/` it names is one its task may
/// change. Those are paths with an extension and the policy's off-limits names with or
/// without one, such as `.env` and `.git/hooks/pre-commit` (#2443). Only a step whose task
/// changes files, one that runs a model, is checked.
fn change_refusals(step: &Step) -> Vec<String> {
    if !step.runs_model() {
        return Vec::new();
    }
    super::waits::files_changed(step.own_text())
        .into_iter()
        .filter_map(|path| crate::llm::policy::change_refusal(&path))
        .map(|why| {
            format!(
                "it asks to change a path no task may change: {why}. If it only reads or \
                 mentions the path, name it after \"Read first:\", \"Follow\" or \"see\""
            )
        })
        .collect()
}

/// Why `peer` can't open a pull request in its folder `folder` for you, if it can't: it
/// doesn't share it, the folder doesn't take pull request steps, or you lack edit access.
pub fn pull_request_refusal(peer: &PeerInfo, folder: &str) -> Option<String> {
    use crate::llm::Access;
    match peer.shares.iter().find(|s| s.name == folder) {
        None => Some(format!(
            "{} shares no folder '{folder}' with you, so it can't open its pull request",
            peer.name
        )),
        Some(share) if !share.pull_requests => Some(format!(
            "folder '{folder}' on {} doesn't take pull request steps (its owner allows them with: proofkin share pull-requests {folder}), or its agent is older",
            peer.name
        )),
        Some(share) if share.access < Access::WorkspaceWrite => Some(format!(
            "a pull request step needs edit access in '{folder}' on {}; you have {}",
            peer.name, share.access
        )),
        Some(_) => None,
    }
}

// Conflict updates, review fixes and CI fixes without required checks shipped in v0.35.0
// (#427, #465, #467 and #475).
pub(super) fn pull_request_version_warning(step: &Step, peer: &PeerInfo) -> Option<String> {
    let version = peer.version.as_deref().filter(|_| step.pr)?;
    let mut missing = [
        (!step.ci_off, "fix CI", "0.35.0"),
        (!step.update_off, "update for merge conflicts", "0.35.0"),
        (!step.comments_off, "fix review comments", "0.35.0"),
    ]
    .into_iter()
    .filter(|(on, _, since)| *on && peer.older_than(since))
    .map(|(_, action, since)| format!("won't {action} (v{since} does)"));
    let first = missing.next()?;
    let mut warning = format!(
        "{} runs v{version}: its pull request step {first}",
        peer.name
    );
    for action in missing {
        warning.push_str("; ");
        warning.push_str(&action);
    }
    Some(warning)
}

/// What a pull request step's card says when its boss's **Ask Copilot to review each pull
/// request** is on but `peer` runs a release from before [`crate::pulls::COPILOT_ASK_SINCE`],
/// which opens the pull request without asking Copilot on that switch (#1282).
pub(super) fn copilot_version_note(peer: &PeerInfo) -> Option<String> {
    let since = crate::pulls::COPILOT_ASK_SINCE;
    let version = peer.version.as_deref().filter(|_| peer.older_than(since))?;
    Some(format!(
        "{}: {} runs v{version} (v{since} asks)",
        crate::pulls::COPILOT_NOT_ASKED,
        peer.name
    ))
}

/// What a pull request step's card says when its run is tracked in Azure Boards but `peer`
/// runs a release from before [`crate::pulls::WORK_ITEM_SINCE`], which opens the pull request
/// without linking the step's work item (#1891).
pub(super) fn work_item_version_note(peer: &PeerInfo) -> Option<String> {
    let since = crate::pulls::WORK_ITEM_SINCE;
    let version = peer.version.as_deref().filter(|_| peer.older_than(since))?;
    Some(format!(
        "{}: {} runs v{version} (v{since} links it)",
        crate::pulls::WORK_ITEM_NOT_LINKED,
        peer.name
    ))
}

/// What a pull request step's card says when its plan supersedes pull requests but `peer`
/// runs a release from before [`crate::pulls::SUPERSEDES_SINCE`], which opens the pull request
/// without naming them (#2529). The boss still closes them once it merges.
pub(super) fn supersedes_version_note(peer: &PeerInfo) -> Option<String> {
    let since = crate::pulls::SUPERSEDES_SINCE;
    let version = peer.version.as_deref().filter(|_| peer.older_than(since))?;
    Some(format!(
        "its pull request won't name the pull requests the plan supersedes: {} runs v{version} \
         (v{since} names them)",
        peer.name
    ))
}

/// What a pull request step's card says when its plan wrote the pull request's description but
/// `peer` runs a release from before [`crate::pulls::DESCRIPTION_SINCE`], which opens it with
/// Proofkin's own words alone (#4643).
pub(super) fn description_version_note(peer: &PeerInfo) -> Option<String> {
    let since = crate::pulls::DESCRIPTION_SINCE;
    let version = peer.version.as_deref().filter(|_| peer.older_than(since))?;
    Some(format!(
        "its pull request won't have the description the plan wrote: {} runs v{version} \
         (v{since} adds it)",
        peer.name
    ))
}

/// What the check says of a step that names skills only its folder's repository keeps
/// (`names`, see [`Skills::sections_in`]) when peers `able` to run it are from before
/// [`crate::repository_skills::SINCE`]: they don't read repository skills, so they would run
/// it without them (#1540).
fn repository_skills_warning(names: &[&String], able: &[&PeerInfo]) -> Option<String> {
    let since = crate::repository_skills::SINCE;
    if names.is_empty() {
        return None;
    }
    let older: Vec<String> = able
        .iter()
        .filter(|peer| peer.older_than(since))
        .filter_map(|peer| Some(format!("{} (v{})", peer.name, peer.version.as_deref()?)))
        .collect();
    if older.is_empty() {
        return None;
    }
    let skills = if names.len() == 1 { "skill" } else { "skills" };
    let names: Vec<String> = names.iter().map(|name| format!("'{name}'")).collect();
    Some(format!(
        "{} would run it without {skills} {}, which only its folder's repository keeps: peers \
         before v{since} don't read repository skills",
        older.join(", "),
        names.join(", ")
    ))
}

/// What the check, and a pull request step's card, say when the step adds `labels` and peers
/// that can open its pull request (`able`) run a release from before
/// [`crate::pulls::LABELS_SINCE`]: they would open it without them.
pub(super) fn labels_warning(labels: &[String], able: &[&PeerInfo]) -> Option<String> {
    let since = crate::pulls::LABELS_SINCE;
    if labels.is_empty() {
        return None;
    }
    let older: Vec<String> = able
        .iter()
        .filter(|peer| peer.older_than(since))
        .filter_map(|peer| Some(format!("{} (v{})", peer.name, peer.version.as_deref()?)))
        .collect();
    if older.is_empty() {
        return None;
    }
    Some(format!(
        "{} would open its pull request without the label{} {}: peers before v{since} don't \
         add labels",
        older.join(", "),
        if labels.len() == 1 { "" } else { "s" },
        labels.join(", ")
    ))
}

pub(super) fn pull_request_routing_note(step: &Step, peers: &[&PeerInfo]) -> Option<String> {
    if !step.pr {
        return None;
    }
    let warnings: Vec<_> = peers
        .iter()
        .filter_map(|peer| pull_request_version_warning(step, peer))
        .collect();
    if warnings.is_empty() {
        None
    } else if matches!(step.target, Target::Squad(_)) {
        Some(format!(
            "skipping older squad members: {}",
            warnings.join("; ")
        ))
    } else {
        Some(warnings.join("; "))
    }
}

/// Why `peer` can't run `step`, a fan-in (`apply=a,b`, #2309), if it can't: it runs a release
/// from before [`crate::llm::FAN_IN_SINCE`], which would start from the first step's work
/// alone, without merging the others' onto it.
pub(super) fn fan_in_refusal(step: &Step, peer: &PeerInfo) -> Option<String> {
    let since = crate::llm::FAN_IN_SINCE;
    if !step.fans_in() || !peer.older_than(since) {
        return None;
    }
    Some(format!(
        "{} runs v{}: it would start from the work of {} alone (v{since} merges the work of each \
         step it applies)",
        peer.name,
        peer.version.as_deref().unwrap_or_default(),
        step.apply[0]
    ))
}

/// Why `peer` can't run `step`, if it can't: provider, folder, checks, access.
pub(super) fn unable(step: &Step, peer: &PeerInfo) -> Option<String> {
    use crate::llm::Access;
    if step.pr {
        return pull_request_refusal(peer, step.share.as_deref().unwrap_or_default()).or_else(
            || {
                if matches!(step.target, Target::Squad(_)) {
                    pull_request_version_warning(step, peer)
                } else {
                    None
                }
            },
        );
    }
    if step.team.is_some() {
        let folder = step.share.as_deref().unwrap_or(crate::shares::DATA_SHARE);
        return match peer.shares.iter().find(|s| s.name == folder) {
            None => Some(format!(
                "{} shares no folder '{folder}' with you, so its team can't take it",
                peer.name
            )),
            Some(share) if !share.team => Some(format!(
                "folder '{folder}' on {} has no team plan (its owner sets one with: proofkin share team {folder} FILE), or its agent is older",
                peer.name
            )),
            Some(share) if share.access < Access::WorkspaceWrite => Some(format!(
                "a team step needs edit access in '{folder}' on {}; you have {}",
                peer.name, share.access
            )),
            Some(_) => None,
        };
    }
    if !peer.capabilities.contains(&step.provider) {
        return Some(format!("{} doesn't serve {}", peer.name, step.provider));
    }
    // A deployed agent runs only its own release, never the one the step is pinned to.
    if let Some(why) = super::releases::deployed_refusal(step, peer) {
        return Some(why);
    }
    // A worker from before it would run a task that only reads with all the access it has.
    if step.read_only && peer.older_than(crate::llm::READ_ONLY_SINCE) {
        return Some(format!(
            "{} runs v{}: it would run its task with all its access in the folder (v{} runs a \
             task that only reads read-only)",
            peer.name,
            peer.version.as_deref().unwrap_or_default(),
            crate::llm::READ_ONLY_SINCE
        ));
    }
    let folder = step.share.as_deref().unwrap_or(crate::shares::DATA_SHARE);
    let Some(share) = peer.shares.iter().find(|s| s.name == folder) else {
        let shared: Vec<&str> = peer.shares.iter().map(|s| s.name.as_str()).collect();
        return Some(format!(
            "{} shares no folder '{folder}' with you (it shares: {})",
            peer.name,
            if shared.is_empty() {
                "none".into()
            } else {
                shared.join(", ")
            }
        ));
    };
    if step.checks.iter().any(|c| c == crate::spec::DEPS)
        && let Some(reason) =
            crate::shares::deps_refusal(share.access, share.worktrees, || share.cargo_lock)
    {
        return Some(format!("folder '{folder}' on {}: {reason}", peer.name));
    }
    if step.checks.iter().any(|c| c == crate::spec::CHANGED) {
        if peer.older_than(crate::changed_tests::SINCE) {
            return Some(format!(
                "{} runs v{}: it has no check {} (v{} does)",
                peer.name,
                peer.version.as_deref().unwrap_or_default(),
                crate::spec::CHANGED,
                crate::changed_tests::SINCE
            ));
        }
        if let Some(reason) = crate::shares::changed_refusal(share.access) {
            return Some(format!("folder '{folder}' on {}: {reason}", peer.name));
        }
    }
    if step.checks.iter().any(|c| c == crate::spec::HOOKS) {
        if peer.older_than(crate::spec::HOOKS_SINCE) {
            return Some(format!(
                "{} runs v{}: it has no check {} (v{} does)",
                peer.name,
                peer.version.as_deref().unwrap_or_default(),
                crate::spec::HOOKS,
                crate::spec::HOOKS_SINCE
            ));
        }
        if let Some(reason) = crate::shares::hooks_refusal(share.access) {
            return Some(format!("folder '{folder}' on {}: {reason}", peer.name));
        }
    }
    let missing: Vec<&str> = step
        .checks
        .iter()
        .filter(|c| !crate::spec::is_built_in(c) && !share.checks.contains(c))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Some(format!(
            "folder '{folder}' on {} has no check {} (it has: {}); its owner adds checks with share add --check NAME=COMMAND{}",
            peer.name,
            missing.join(", "),
            if share.checks.is_empty() {
                "none".into()
            } else {
                share.checks.join(", ")
            },
            crate::spec::group_hint(&missing)
        ));
    }
    if step.checks.iter().any(|c| !crate::spec::is_built_in(c)) && share.access < Access::Full {
        return Some(format!(
            "verify= with the folder's own checks needs full access, you have {} in '{folder}' on {} (built-in spec:, design: and review: checks need only read access)",
            share.access, peer.name
        ));
    }
    if (!step.apply.is_empty() || step.base.is_some())
        && !(share.worktrees && share.access >= Access::WorkspaceWrite)
    {
        return Some(format!(
            "{}= needs edit access in a folder shared with --worktrees; '{folder}' on {} isn't",
            if step.apply.is_empty() {
                "base"
            } else {
                "apply"
            },
            peer.name
        ));
    }
    if let Some(why) = fan_in_refusal(step, peer) {
        return Some(why);
    }
    let missing: Vec<&str> = step
        .mcp
        .iter()
        .filter(|m| !share.mcp.contains(m))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Some(format!(
            "folder '{folder}' on {} offers you no MCP server {} (you may use: {}); its owner adds servers with mcp add",
            peer.name,
            missing.join(", "),
            if share.mcp.is_empty() {
                "none".into()
            } else {
                share.mcp.join(", ")
            }
        ));
    }
    if !step.mcp.is_empty() && step.provider == Provider::Codex {
        return Some("mcp= needs copilot or claude; Codex tasks can't use MCP servers".into());
    }
    None
}

/// The one repository reported for the plan's work folders, if there is one. A squad
/// may run a step on any of its capable peers, so consider each of their folders.
pub(crate) fn work_repo<'a>(
    plan: &Plan,
    peers: &'a [PeerInfo],
    squads: &SquadStore,
) -> Option<(&'a str, &'a str)> {
    match work_repos(plan, peers, squads).as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

/// Each repository reported for the plan's work folders (host and slug), once, in the order
/// its steps name them. A squad may run a step on any of its capable peers, so each of their
/// folders counts.
pub(crate) fn work_repos<'a>(
    plan: &Plan,
    peers: &'a [PeerInfo],
    squads: &SquadStore,
) -> Vec<(&'a str, &'a str)> {
    work_folders(plan, peers, squads).repos
}

/// What the plan's work folders report now (see [`work_folders`]).
#[derive(Debug, Default)]
pub(crate) struct WorkFolders<'a> {
    /// Each repository reported for them (see [`work_repos`]).
    pub(crate) repos: Vec<(&'a str, &'a str)>,
    /// Each folder that none of the members that may run its step reports, once: none of them
    /// is online, or able to run it.
    pub(crate) unreported: Vec<String>,
}

/// The repositories the plan's work folders report (see [`work_repos`]), and the folders no
/// member that may run their steps reports now. A folder a member reports with no repository
/// is in none.
pub(crate) fn work_folders<'a>(
    plan: &Plan,
    peers: &'a [PeerInfo],
    squads: &SquadStore,
) -> WorkFolders<'a> {
    let routes = PullRequestRoutes::new(plan, squads);
    let mut found = WorkFolders::default();
    for step in &plan.steps {
        let Some(folder) = step.share.as_deref() else {
            continue;
        };
        if step.approve || step.team.is_some() {
            continue;
        }
        let candidates: Vec<&PeerInfo> = match &step.target {
            Target::Peer(name) => peers.iter().filter(|p| &p.name == name).collect(),
            Target::Squad(name) => squads
                .online(name, peers)
                .unwrap_or_default()
                .into_iter()
                .filter(|p| unable(step, p).is_none() && routes.refusal(step, p, None).is_none())
                .collect(),
            Target::Workiq => continue,
        };
        let shares: Vec<&ShareInfo> = candidates
            .into_iter()
            .filter_map(|peer| peer.shares.iter().find(|s| s.name == folder))
            .collect();
        if shares.is_empty() {
            if !found.unreported.iter().any(|f| f == folder) {
                found.unreported.push(folder.to_owned());
            }
            continue;
        }
        for (host, slug) in shares.into_iter().filter_map(ShareInfo::repo_parts) {
            if !found.repos.iter().any(|(other_host, other_slug)| {
                host.eq_ignore_ascii_case(other_host) && slug.eq_ignore_ascii_case(other_slug)
            }) {
                found.repos.push((host, slug));
            }
        }
    }
    found
}

/// Whether `folder`, which no connected member reports (see [`WorkFolders::unreported`]), may be
/// reported once an allowlisted peer connects: a step of `plan` that works in it is pinned to
/// one that isn't connected, or goes to a squad with such a member.
pub(crate) fn awaits_offline_peer(
    plan: &Plan,
    folder: &str,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> bool {
    let offline = |name: &str| {
        recipients.trust.get_by_name(name).is_some() && !peers.iter().any(|p| p.name == name)
    };
    plan.steps
        .iter()
        .filter(|s| s.share.as_deref() == Some(folder) && !s.approve && s.team.is_none())
        .any(|step| match &step.target {
            Target::Peer(name) => offline(name),
            Target::Squad(name) => squad_receivers(name, peers, squads, recipients)
                .iter()
                .any(|(name, _)| offline(name)),
            Target::Workiq => false,
        })
}

/// Who `step` goes to, by name: the connected peer it names, or the members of its squad (also
/// those that are offline, as they may be sent it later).
fn receivers_of(
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> Vec<(String, EndpointId)> {
    if step.availability.is_some() {
        return Vec::new();
    }
    match &step.target {
        Target::Squad(name) => squad_receivers(name, peers, squads, recipients),
        Target::Workiq => Vec::new(),
        Target::Peer(name) => peers
            .iter()
            .filter(|p| &p.name == name)
            .map(|p| (p.name.clone(), p.id))
            .collect(),
    }
}

/// The members of squad `name`, by name, those that are offline too.
fn squad_receivers(
    name: &str,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> Vec<(String, EndpointId)> {
    if squads.is_any(name) {
        let mut all: Vec<(String, EndpointId)> =
            peers.iter().map(|p| (p.name.clone(), p.id)).collect();
        for peer in &recipients.trust.peers {
            if !all.iter().any(|(name, _)| name == &peer.name) {
                all.push((peer.name.clone(), peer.id));
            }
        }
        return all;
    }
    squads
        .get(name)
        .map(|squad| {
            squad
                .members
                .iter()
                .filter_map(|member| {
                    let id = peers
                        .iter()
                        .find(|p| &p.name == member)
                        .map(|p| p.id)
                        .or_else(|| recipients.trust.get_by_name(member).map(|p| p.id))?;
                    Some((member.clone(), id))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Every peer `step` may run on, by name, for what its sharing scopes warn of (#1551): those
/// it goes to (see [`receivers_of`]), and the members of a pinned step's fallback squad.
fn may_run_on(
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> Vec<(String, EndpointId)> {
    let mut all = receivers_of(step, peers, squads, recipients);
    if let Some(fallback) = step
        .fallback
        .as_ref()
        .filter(|_| step.availability.is_none())
    {
        for member in squad_receivers(&fallback.squad, peers, squads, recipients) {
            if !all.iter().any(|(name, _)| name == &member.0) {
                all.push(member);
            }
        }
    }
    all
}

/// `names` in words: "alice", "alice and bob", "alice, bob and carol", or the first three and
/// how many more.
fn names_in_words(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] if names.len() <= 3 => format!("{} and {last}", rest.join(", ")),
        _ => format!("{} and {} more", names[..3].join(", "), names.len() - 3),
    }
}

/// The plan check's errors for Microsoft 365 content that members may not receive, from the
/// refusals `refused` (step, member, its ID, why): one per cause, naming its steps and members,
/// with each member's ID and grant command folded in its details (#2562). Running without that
/// content comes first: removing the marked topics from the `context=` of those steps and the
/// steps before them, as its fix does. A grant is the owner's decision, and a member on a
/// personal machine gets none: Microsoft 365 content stays on managed machines.
fn m365_problems(
    plan: &Plan,
    kb: &KnowledgeBase,
    refused: &[(String, String, EndpointId, super::M365Refusal)],
) -> Vec<Problem> {
    type Cause = (Vec<String>, Option<super::M365Cause>);
    type Refused = (String, String, EndpointId, super::M365Refusal);
    let mut causes: Vec<(Cause, Vec<&Refused>)> = Vec::new();
    for entry in refused {
        let refusal = &entry.3;
        let cause = (
            refusal.needed.clone(),
            refusal.grant.as_ref().map(|_| refusal.cause.clone()),
        );
        match causes.iter_mut().find(|(c, _)| *c == cause) {
            Some((_, entries)) => entries.push(entry),
            None => causes.push((cause, vec![entry])),
        }
    }
    let marked: Vec<String> = kb
        .list()
        .into_iter()
        .filter(|t| t.workiq.is_some())
        .map(|t| t.name)
        .collect();
    causes
        .into_iter()
        .map(|((needed, cause), entries)| {
            let mut steps: Vec<&str> = Vec::new();
            let mut members: Vec<(&str, &EndpointId, &super::M365Refusal)> = Vec::new();
            for (step, name, id, refusal) in &entries {
                if !steps.contains(&step.as_str()) {
                    steps.push(step);
                }
                if !members.iter().any(|(n, ..)| n == name) {
                    members.push((name, id, refusal));
                }
            }
            let names: Vec<String> = members.iter().map(|(n, ..)| (*n).to_owned()).collect();
            let several = names.len() > 1;
            let subject = match steps.as_slice() {
                [one] => format!("step '{one}' gets"),
                _ => format!(
                    "steps {} get",
                    names_in_words(&steps.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>())
                ),
            };
            let what = format!(
                "{subject} Microsoft 365 content (labels: {}) that {} may not receive",
                needed.join(", "),
                names_in_words(&names)
            );
            let message = match &cause {
                Some(cause) => format!(
                    "{what}: {}. Run without that content, or, if you decide {} may have it, \
                     grant it: the plan check lists the commands",
                    cause.why(several),
                    if several { "they" } else { &names[0] }
                ),
                None => format!(
                    "{what}: {} a personal machine, and {}. Run without that content, or give \
                     the work to a member on a managed machine",
                    if several { "each is on" } else { "it is" },
                    crate::work_guard::M365_STAYS
                ),
            };
            let details = members
                .iter()
                .map(|(name, id, refusal)| match &refusal.grant {
                    Some(command) => format!("{name}: {command}"),
                    None => format!("{name} ({id}): a personal machine, no grant"),
                })
                .collect();
            // The marked topics the steps and the steps before them take.
            let mut edits: Vec<Edit> = Vec::new();
            let mut takers: Vec<String> = Vec::new();
            for step in &steps {
                for id in std::iter::once((*step).to_owned()).chain(ancestors(plan, step)) {
                    if !takers.contains(&id) {
                        takers.push(id);
                    }
                }
            }
            for step in plan.steps.iter().filter(|s| takers.contains(&s.id)) {
                let topics: Vec<&str> = step
                    .context
                    .iter()
                    .filter(|t| *t == "all" || marked.contains(t))
                    .map(String::as_str)
                    .collect();
                if !topics.is_empty() {
                    edits.push(Edit::Remove {
                        step: step.id.clone(),
                        option: format!("context={}", topics.join(",")),
                    });
                }
            }
            let fixes = if edits.is_empty() {
                Vec::new()
            } else {
                vec![Fix {
                    label: "Run without that content".to_owned(),
                    edits,
                }]
            };
            Problem {
                step: steps.first().map(|s| (*s).to_owned()),
                claim: None,
                code: Some("m365-content"),
                error: true,
                info: false,
                details,
                message,
                fixes,
            }
        })
        .collect()
}

/// Compare the actual limit with the measured p90, not the five-minute boundary a draft
/// would use. Only model steps have a provider default, never a pull request step.
fn timeout_warning(step: &Step, history: &History) -> Option<String> {
    let folder = step.share.as_deref()?;
    let role = role_times::role(step)?;
    let timeout = step
        .timeout
        .or_else(|| super::fan_in::default_timeout(step))?;
    let times = history.get(folder)?.get(&role)?;
    let p90 = times.p90_ms.div_ceil(1000);
    if timeout >= p90 {
        return None;
    }
    let role = role.name();
    let limit = timeout_text(timeout);
    let limit = match step.timeout {
        Some(_) => format!("timeout={limit}"),
        None => format!("default timeout of {limit}"),
    };
    Some(format!(
        "{limit} is below {} for {role} steps in {folder} (p90 of the last {} passing steps)",
        timeout_text(p90),
        times.count
    ))
}

/// Checks `plan` against what is known now (connected peers, their folders, checks
/// and access, squads, knowledge and skills) so problems show before anything runs.
pub fn preflight(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    kb: &KnowledgeBase,
    skills: &Skills,
    recipients: &Recipients,
) -> Vec<Problem> {
    preflight_for(plan, peers, squads, kb, skills, recipients, false)
}

/// [`preflight`] for a check that uses only its errors: without the warnings of timeouts, which
/// take measuring the past runs' steps (#4402).
pub(crate) fn preflight_untimed(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    kb: &KnowledgeBase,
    skills: &Skills,
    recipients: &Recipients,
) -> Vec<Problem> {
    preflight_when(plan, peers, squads, kb, skills, recipients, When::Untimed)
}

/// [`preflight_untimed`], with the steps one connected peer can take alone: it passes all that
/// the plan check and its squad's placement ask of a member, which a plan without errors may
/// only find in several.
pub(crate) fn preflight_placed(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    kb: &KnowledgeBase,
    skills: &Skills,
    recipients: &Recipients,
) -> (Vec<Problem>, HashSet<String>) {
    check_plan(plan, peers, squads, kb, skills, recipients, When::Untimed)
}

/// A schedule can wait for an allowlisted peer even when the step is strictly pinned.
/// Decide that here, not by matching the words of a problem after the check.
pub(crate) fn preflight_for(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    kb: &KnowledgeBase,
    skills: &Skills,
    recipients: &Recipients,
    scheduling: bool,
) -> Vec<Problem> {
    let when = if scheduling {
        When::Scheduled
    } else {
        When::Now
    };
    preflight_when(plan, peers, squads, kb, skills, recipients, when)
}

/// The code of the note that a resumed pull request step waits for the member holding its
/// branch (see [`preflight_resumed`]).
pub(crate) const WAITS_FOR_HOLDER: &str = "waits-for-holder";

/// [`preflight`] of a run that resumes another, reusing the steps `finished` as they ended. A
/// pull request step whose branch one of those made on an allowlisted member that isn't
/// connected isn't refused because no other member can make that branch or take the step
/// (#4013), whether it is on a squad or pinned to that member: it waits for that member as the
/// plan runs (see [`super::holder_waits`]), which a [`WAITS_FOR_HOLDER`] note says.
pub(crate) fn preflight_resumed(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    kb: &KnowledgeBase,
    skills: &Skills,
    recipients: &Recipients,
    finished: &BTreeMap<String, StepState>,
) -> Vec<Problem> {
    let when = When::Resumed { finished };
    preflight_when(plan, peers, squads, kb, skills, recipients, when)
}

/// [`preflight_resumed`] for a check that uses only its errors, as [`preflight_untimed`].
pub(crate) fn preflight_resumed_untimed(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    kb: &KnowledgeBase,
    skills: &Skills,
    recipients: &Recipients,
    finished: &BTreeMap<String, StepState>,
) -> Vec<Problem> {
    let when = When::ResumedUntimed { finished };
    preflight_when(plan, peers, squads, kb, skills, recipients, when)
}

/// When the plan checked is to run: now, now with its timeouts left unchecked, on its schedule,
/// or now with the steps of the run it resumes that it reuses, as they ended, its timeouts
/// checked or not.
#[derive(Clone, Copy)]
enum When<'a> {
    Now,
    Untimed,
    Scheduled,
    Resumed {
        finished: &'a BTreeMap<String, StepState>,
    },
    ResumedUntimed {
        finished: &'a BTreeMap<String, StepState>,
    },
}

/// The issue of a work repository whose text each step of `plan` will get, by step, in words
/// (see [`super::managed::work_issue`]), as `recipients` tell (#4430): the run reads it once it
/// has started, so what the plan says of its issues tells it before. None without the owner's
/// profile, or for a run that isn't tracked: it reads no issue (see
/// [`super::managed::issue_in_words`] for its steps' own words).
fn work_issues(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> HashMap<String, String> {
    let reads = plan.names_issues() && plan.track != Some(super::Track::Off);
    let Some(owner) = recipients.owner.as_ref().filter(|_| reads) else {
        return HashMap::new();
    };
    let repos = crate::tracker::work_repositories(owner, plan, peers, squads);
    let Ok(Some(tracker)) = crate::tracker::run_tracker(owner, plan, &repos) else {
        return HashMap::new();
    };
    let given = crate::tracker::issues_given(plan, &repos, &tracker);
    given
        .into_iter()
        .filter_map(|(step, issues)| {
            let work = issues.iter().find_map(|issue| {
                super::managed::work_issue_in(&issue.repo, issue.number, recipients)
            })?;
            Some((step, work))
        })
        .collect()
}

/// The one GitHub repository (host and slug) pull request step `step` opens its pull request
/// in, as the connected peers it may go to say of its folder; none when they don't agree.
fn pull_request_repo<'a>(
    step: &Step,
    peers: &'a [PeerInfo],
    squads: &SquadStore,
) -> Option<(&'a str, &'a str)> {
    let folder = step.share.as_deref()?;
    let may: Vec<&PeerInfo> = match &step.target {
        Target::Peer(name) => peers.iter().filter(|p| &p.name == name).collect(),
        Target::Squad(name) => squads.online(name, peers)?,
        Target::Workiq => return None,
    };
    let mut repos = may
        .into_iter()
        .filter_map(|peer| peer.shares.iter().find(|s| s.name == folder)?.repo_parts())
        .filter(|(host, _)| RepoHost::of_host(host) != RepoHost::AzureRepos);
    let (host, slug) = repos.next()?;
    repos
        .all(|(h, s)| h.eq_ignore_ascii_case(host) && s.eq_ignore_ascii_case(slug))
        .then_some((host, slug))
}

/// What the plan check says of the peers that would review a step's pull request.
#[derive(Default)]
struct PeerReviewProblems {
    warnings: Vec<String>,
    /// What is only worth knowing: GitHub still asks these peers' accounts.
    notes: Vec<String>,
    /// The peers `reviewers=` names whose accounts need no other warning.
    said: Vec<String>,
}

/// What is missing for peers to review pull request step `step`'s pull request in repository
/// `host`/`slug` (#4770), as [`crate::agent::Agent::can_review`] says it: for each peer its
/// `reviewers=` names that can't, and for those that offer to when none of them can.
fn peer_review_problems(
    step: &Step,
    (host, slug): (&str, &str),
    squads: &SquadStore,
    recipients: &Recipients,
) -> PeerReviewProblems {
    let mut found = PeerReviewProblems::default();
    let Some(judged) = &recipients.judged_offers else {
        return found;
    };
    let mut named: Vec<&str> = Vec::new();
    let mut reviewed = false;
    for name in step.reviewers.iter().flatten() {
        let Some(peer) = recipients.trust.get_by_name(name) else {
            continue;
        };
        named.push(name);
        let cant = match judged.can_review(&peer.id, name, host, slug) {
            Ok(_) => {
                reviewed = true;
                found.said.push(name.clone());
                continue;
            }
            Err(cant) => cant,
        };
        let why = cant.sentence();
        match recipients.peer_login(&peer.id) {
            Some(login) if cant.offer.is_none() => found.notes.push(format!(
                "reviewers= names {name}, whose agent can't review the pull request: {why}. \
                 GitHub still asks {login} to review it"
            )),
            _ => found.warnings.push(format!(
                "reviewers= names {name}, but it can't review the pull request: {why}"
            )),
        }
        // One that is connected and offers nothing may still prove an account for GitHub to ask.
        if cant.offer.is_some() || !judged.connected(&peer.id) {
            found.said.push(name.clone());
        }
    }
    let asked = |peer: &str| match &step.reviewers {
        None => true,
        Some(names) => names
            .iter()
            .filter_map(|name| name.strip_prefix('#'))
            .any(|squad| {
                squad == ANY_SQUAD
                    || squads
                        .get(squad)
                        .is_some_and(|s| s.members.iter().any(|member| member == peer))
            }),
    };
    let mut refused: Vec<(String, String)> = Vec::new();
    for (name, offer) in judged.at(host, slug) {
        if !asked(name) {
            continue;
        }
        match offer {
            Ok(_) => reviewed = true,
            Err(cant) if !named.contains(&name) => {
                refused.push((name.to_owned(), cant.sentence()));
            }
            Err(_) => {}
        }
    }
    if !reviewed && !refused.is_empty() {
        refused.sort();
        let (names, whys): (Vec<String>, Vec<String>) = refused.into_iter().unzip();
        found.warnings.push(format!(
            "no peer can review the pull request, though {} offer{} to review {slug}'s: {}",
            names.join(", "),
            if names.len() == 1 { "s" } else { "" },
            whys[..whys.len().min(3)].join(". ")
        ));
    }
    found
}

fn preflight_when(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    kb: &KnowledgeBase,
    skills: &Skills,
    recipients: &Recipients,
    when: When,
) -> Vec<Problem> {
    check_plan(plan, peers, squads, kb, skills, recipients, when).0
}

/// The problems of `plan`, and the steps one connected peer can take (see [`preflight_placed`]).
fn check_plan<'p>(
    plan: &Plan,
    peers: &'p [PeerInfo],
    squads: &SquadStore,
    kb: &KnowledgeBase,
    skills: &Skills,
    recipients: &Recipients,
    when: When,
) -> (Vec<Problem>, HashSet<String>) {
    let mut placed: HashSet<String> = HashSet::new();
    let scheduling = matches!(when, When::Scheduled);
    // The member a resumed step waits for, as only it holds the branch the step opens.
    let away_holder = |step: &Step| {
        let (When::Resumed { finished } | When::ResumedUntimed { finished }) = when else {
            return None;
        };
        let holder = holder_of(plan, step, &step.target, finished, squads)?;
        let away = recipients.trust.get_by_name(&holder.peer).is_some()
            && !peers.iter().any(|peer| peer.name == holder.peer);
        away.then_some(holder)
    };
    let waits_for_holder = |step: &Step, holder: &Holder| Problem {
        step: Some(step.id.clone()),
        claim: None,
        code: Some(WAITS_FOR_HOLDER),
        error: false,
        info: false,
        details: Vec::new(),
        message: holder.waiting(Presence::Away),
        fixes: Vec::new(),
    };
    let mut holder_notes: Vec<Problem> = Vec::new();
    let work_issues = work_issues(plan, peers, squads, recipients);
    let in_words = super::managed::issue_in_words(plan, peers, squads, recipients);
    let marked = plan.marked(kb);
    let routes = PullRequestRoutes::new(&marked, squads);
    // A scheduled step goes to the peer it is pinned to once that peer connects.
    let goes_to = |step: &Step| {
        let found = receivers_of(step, peers, squads, recipients);
        match &step.target {
            Target::Peer(name) if scheduling && found.is_empty() && step.availability.is_none() => {
                let peer = recipients.trust.get_by_name(name);
                peer.map(|p| (p.name.clone(), p.id)).into_iter().collect()
            }
            _ => found,
        }
    };
    // What the steps with `workiq=` bring: the labels a granted peer's grant allows are
    // known now; what an own worker's results hold is known only when the step runs.
    let workiq_steps: HashSet<String> = plan
        .steps
        .iter()
        .filter(|s| s.brings_m365())
        .map(|s| s.id.clone())
        .collect();
    let mut seeds: HashMap<String, Vec<String>> = HashMap::new();
    let mut pending: HashSet<String> = HashSet::new();
    for step in plan.steps.iter().filter(|s| s.brings_m365()) {
        let mut granted: Vec<String> = Vec::new();
        for (_, id) in goes_to(step) {
            match recipients.audience_of(&id) {
                Some(Audience::Peer { labels }) => granted = union_labels(&granted, &labels),
                Some(Audience::Local) => {
                    pending.insert(step.id.clone());
                }
                None => {}
            }
        }
        if step.is_workiq() {
            // Run by this agent: what it finds is known only when it runs.
            pending.insert(step.id.clone());
        }
        seeds.insert(step.id.clone(), granted);
    }
    let seeded = plan.marked_with(kb, &seeds);
    let mut problems: Vec<Problem> = plan
        .steps
        .iter()
        .filter(|step| step.prompt == TODO_TASK)
        .map(|step| Problem {
            step: Some(step.id.clone()),
            claim: None,
            code: Some("todo-task"),
            error: true,
            info: false,
            details: Vec::new(),
            message: format!("the task is still \"{TODO_TASK}\": say what the step should do"),
            fixes: Vec::new(),
        })
        .collect();
    // A review step with one attempt fails the plan when its model's run passes the provider's
    // hour, which a whole-change review often does (#2490).
    problems.extend(
        marked
            .steps
            .iter()
            .filter(|s| s.is_review() && !s.checks.is_empty() && s.attempts.unwrap_or(1) == 1)
            .map(|step| Problem {
                step: Some(step.id.clone()),
                claim: None,
                code: Some("review-attempts"),
                error: false,
                info: true,
                details: Vec::new(),
                message: "it reviews the work with attempts=1: a whole-change review often \
                          passes its model's hour, and its run then goes on past it only once; \
                          give it `attempts=2` so its work goes on in another attempt"
                    .to_owned(),
                fixes: vec![Fix {
                    label: "Give it attempts=2".to_owned(),
                    edits: vec![Edit::Add {
                        step: step.id.clone(),
                        option: "attempts=2".to_owned(),
                    }],
                }],
            }),
    );
    let mut m365_refused: Vec<(String, String, EndpointId, super::M365Refusal)> = Vec::new();
    // What each pinned step's release is (#3048): shown after the problems.
    let mut releases_shown: Vec<Problem> = Vec::new();
    // The peers `reviewers=` names that GitHub asks, though their agents can't review (#4770).
    let mut review_notes: Vec<Problem> = Vec::new();
    let mut report = |step: Option<&Step>, error: bool, message: String| {
        problems.push(Problem {
            step: step.map(|s| s.id.clone()),
            claim: None,
            code: None,
            error,
            info: false,
            details: Vec::new(),
            message,
            fixes: Vec::new(),
        })
    };
    if plan.model.is_some()
        && !plan
            .steps
            .iter()
            .any(|s| s.runs_model() && s.model.is_none())
    {
        report(
            None,
            false,
            "model: has no model step without its own model=".into(),
        );
    }
    if plan.effort.is_some()
        && !plan
            .steps
            .iter()
            .any(|s| s.runs_model() && s.effort.is_none())
    {
        report(
            None,
            false,
            "effort: has no model step without its own effort=".into(),
        );
    }
    if plan.context_window.is_some()
        && !plan
            .steps
            .iter()
            .any(|s| s.runs_model() && s.context_window.is_none())
    {
        report(
            None,
            false,
            "context: has no model step without its own context=max or context=default".into(),
        );
    }
    let unknown_peer = |name: &str| scheduling && recipients.trust.get_by_name(name).is_none();
    let offline =
        |name: &str| format!("{name} isn't connected now: each run waits up to an hour for it.");
    let untimed = matches!(when, When::Untimed | When::ResumedUntimed { .. });
    let runs_dir = recipients.runs_dir.as_ref().filter(|_| !untimed);
    let history = runs_dir.map(|dir| {
        let wanted = marked.steps.iter().filter_map(|step| {
            step.timeout
                .or_else(|| super::fan_in::default_timeout(step))?;
            Some((step.share.as_deref()?, role_times::role(step)?))
        });
        role_times::measure(dir, wanted)
    });
    for own in &marked.steps {
        if own.availability.is_some()
            && let Target::Peer(name) = &own.target
        {
            match peers.iter().find(|peer| &peer.name == name) {
                Some(peer) if !peer.can_control && !recipients.workers.contains(&peer.id) => {
                    let boss = recipients.profile.as_deref().unwrap_or("this agent");
                    report(
                        Some(own),
                        true,
                        format!(
                            "{name} doesn't let {boss} take it online, paused or offline: run `proofkin peers control {boss} on` on its machine"
                        ),
                    );
                }
                None if unknown_peer(name) => {
                    report(Some(own), true, format!("{name} is not connected"));
                }
                None if scheduling => report(Some(own), false, offline(name)),
                None => {
                    report(Some(own), false, format!("{name} is not connected"));
                }
                _ => {}
            }
            continue;
        }
        if let Some(history) = &history
            && let Some(message) = timeout_warning(own, history)
        {
            report(Some(own), false, message);
        }
        let step = &match with_agent(own, plan, skills) {
            Ok(step) => step,
            Err(e) => {
                report(Some(own), true, format!("{e:#}"));
                own.clone()
            }
        };
        // A deprecated factory agent works, but plans are pointed to its replacement.
        if let Some(name) = own.agent.as_ref().filter(|_| !own.is_workiq())
            && let Ok(agent) = skills.agent(name)
            && let Some(why) = agent.deprecated
        {
            report(Some(own), false, why);
        }
        // The release a pinned step runs as, as its run resolves and sends it (#3048).
        if super::releases::pinned(own).is_some()
            && let Ok(Some(release)) = super::releases::resolve(skills, own)
        {
            releases_shown.push(Problem {
                step: Some(own.id.clone()),
                claim: None,
                code: Some("agent-release"),
                error: false,
                info: true,
                details: Vec::new(),
                message: format!(
                    "it runs agent release {} ({})",
                    release.label(),
                    release.provenance()
                ),
                fixes: Vec::new(),
            });
        }
        let prose = without_code_spans(&step.prompt);
        // In a pull request's title, tell=off would leave its message on (#4783).
        let misplaced = |w: &&str| is_option(w) || (step.pr && w.starts_with("tell="));
        if let Some(word) = prose.split_whitespace().find(misplaced) {
            report(
                Some(step),
                false,
                format!(
                    "{word} is in the task text, so it isn't used as an option: options go before what to do; put it in backticks if it is an example"
                ),
            );
        }
        // A task's sandbox has no network, so it can't read an issue with `gh` (#2460).
        if step.runs_model()
            && let Some(command) = network_instruction(step.own_text())
        {
            report(
                Some(step),
                false,
                format!(
                    "it tells its task to run `{command}`, which needs the network: a task's sandbox can't run it. Say in the step what it needs instead; its task gets the text and comments of the plan's issues it works on (issue=#N) or names (#N)"
                ),
            );
        }
        // What it asks to change that no task may change, wherever it runs (#2300).
        for why in change_refusals(step) {
            report(Some(step), true, why);
        }
        // The skills only its folder's repository keeps: the boss sends no text for them.
        let repository_only: Vec<&String> =
            match skills.sections_in(&step.skills, step.share.as_deref()) {
                Ok((_, sent)) => step
                    .skills
                    .iter()
                    .filter(|name| !sent.iter().any(|s| &s.name == *name))
                    .collect(),
                Err(e) => {
                    report(Some(step), true, format!("{e:#}"));
                    Vec::new()
                }
            };
        if let Err(e) = check_topics(kb, &step.context) {
            report(Some(step), true, format!("{e:#}"));
        }
        if step.brings_m365() && !recipients.workiq_account {
            let profile = recipients
                .profile
                .as_ref()
                .map(|p| format!(" --profile {p}"))
                .unwrap_or_default();
            let what = if step.is_workiq() {
                "a @workiq step"
            } else {
                "workiq="
            };
            report(
                Some(step),
                true,
                format!(
                    "{what} needs this profile's Work IQ sign-in, and there is none; run: proofkin auth login workiq{profile}"
                ),
            );
        }
        if let Some(proposer) = step.applies_changes()
            && !recipients.workiq_changes
        {
            let profile = recipients
                .profile
                .as_ref()
                .map(|p| format!(" --profile {p}"))
                .unwrap_or_default();
            report(
                Some(step),
                true,
                format!(
                    "it makes the Microsoft 365 changes step '{proposer}' proposes, and this profile doesn't allow changes; turn them on with: proofkin workiq changes on{profile}"
                ),
            );
        }
        if step.pr {
            let reviews = pull_request_repo(step, peers, squads)
                .map(|repo| peer_review_problems(step, repo, squads, recipients))
                .unwrap_or_default();
            for (error, message) in reviewer_problems(plan, step, recipients, &reviews.said) {
                report(Some(step), error, message);
            }
            for message in reviews.warnings {
                report(Some(step), false, message);
            }
            review_notes.extend(reviews.notes.into_iter().map(|message| Problem {
                step: Some(step.id.clone()),
                claim: None,
                code: None,
                error: false,
                info: true,
                details: Vec::new(),
                message,
                fixes: Vec::new(),
            }));
        }
        if let (Some(base), Some(dir)) = (&step.base, &recipients.runs_dir)
            && let Err(e) = base_patch(dir, base)
        {
            report(Some(step), true, format!("base={base}: {e:#}"));
        }
        let via_workiq = !step.workiq.is_empty()
            || ancestors(plan, &step.id)
                .iter()
                .any(|a| workiq_steps.contains(a));
        let holds_m365 = step.m365.is_some() || via_workiq;
        let labels = if !holds_m365 {
            Vec::new()
        } else if step.workiq.is_empty() {
            seeded
                .steps
                .iter()
                .find(|s| s.id == step.id)
                .and_then(|s| s.m365.clone())
                .unwrap_or_default()
        } else {
            // Its own results can't be outside its receiver's grant: only what it
            // gets from the steps before it counts.
            let mut labels = step.m365.clone().unwrap_or_default();
            for before in ancestors(plan, &step.id) {
                if let Some(found) = seeded
                    .steps
                    .iter()
                    .find(|s| s.id == before)
                    .and_then(|s| s.m365.as_ref())
                {
                    labels = union_labels(&labels, found);
                }
            }
            labels
        };
        // Why a member may not have the Microsoft 365 content the step holds.
        let m365_refusal = |name: &str, id: &EndpointId| {
            if via_workiq {
                recipients.m365_refusal_for_labels(step, &labels, name, id)
            } else if holds_m365 {
                recipients.m365_refusal(step, name, id)
            } else {
                None
            }
        };
        let kept_own = super::own_peer::kept(plan, step);
        let carries = super::managed::Carries {
            own: kept_own,
            m365: holds_m365 || kept_own,
            work: super::managed::work_given(plan, step, peers, recipients, |id| {
                work_issues.get(id).cloned().or_else(|| in_words.clone())
            }),
        };
        // The members of `members` (its target, or its fallback squad) that may take the step.
        let eligible = |step: &Step, members: &[&'p PeerInfo]| -> Vec<&'p PeerInfo> {
            members
                .iter()
                .copied()
                .filter(|peer| {
                    unable(step, peer).is_none()
                        && routes.refusal(step, peer, None).is_none()
                        && (!step.runs_model() || offers_step(peer, step))
                        && super::own_peer::refusal(step, peer, recipients, squads).is_none()
                        && super::managed::refusal(step, peer, recipients, &carries).is_none()
                        && m365_refusal(&peer.name, &peer.id).is_none()
                })
                .collect()
        };
        // Those of them it can be sent to: only a squad's placement skips a member for its model
        // list or its shell.
        let placeable = |step: &Step, eligible: &[&'p PeerInfo]| -> Vec<&'p PeerInfo> {
            let squad = matches!(step.target, Target::Squad(_));
            let found = eligible.iter().copied();
            found
                .filter(|peer| !squad || super::placement::equipped(step, peer))
                .collect()
        };
        // The browser tests none of those would run for it (#5195). With none, it waits for any
        // that may take it.
        let browser_tests = |step: &Step, members: &[&'p PeerInfo]| {
            let eligible = eligible(step, members);
            let placeable = placeable(step, &eligible);
            let may_run = if placeable.is_empty() {
                &eligible
            } else {
                &placeable
            };
            browser_tests_warning(step, may_run)
        };
        // Whether a scheduled step only waits for an offline peer. What the allowlist says of
        // that peer still counts below; its folders and offers aren't known until it connects.
        let mut waits = false;
        // The offline member a resumed step waits for, as no member that can take it is online:
        // accepted below, if it may have the step.
        let mut waited: Option<Holder> = None;
        let candidates: Vec<&PeerInfo> = match &step.target {
            Target::Workiq => continue,
            Target::Peer(name) if name == "me" => {
                if !step.approve {
                    report(
                        Some(step),
                        true,
                        "@me can only approve (approve @me); tasks run on peers".into(),
                    );
                }
                continue;
            }
            Target::Peer(name) => {
                // Even a step with a fallback must name a known peer when scheduled.
                if unknown_peer(name) {
                    report(Some(step), true, format!("{name} is not connected"));
                    continue;
                }
                let found: Vec<&PeerInfo> = peers.iter().filter(|p| &p.name == name).collect();
                if let Some(fallback) = &step.fallback
                    && squads.online(&fallback.squad, peers).is_none()
                {
                    report(
                        Some(step),
                        true,
                        format!("its fallback #{} is not a squad", fallback.squad),
                    );
                } else if let Some(fallback) = &step.fallback
                    && found.is_empty()
                {
                    report(
                        Some(step),
                        false,
                        format!(
                            "{name} is not connected: it goes to #{} instead",
                            fallback.squad
                        ),
                    );
                    // The owner's knowledge it would take to a member outside its sharing
                    // scope (#1551).
                    if !step.approve {
                        let receivers = may_run_on(step, peers, squads, recipients);
                        for message in super::sharing::scope_warnings(
                            step, kb, skills, &receivers, recipients, squads,
                        ) {
                            report(Some(step), false, message);
                        }
                        let moved = Step {
                            target: Target::Squad(fallback.squad.clone()),
                            fallback: None,
                            ..step.clone()
                        };
                        let members = squads.online(&fallback.squad, peers).unwrap_or_default();
                        if let Some(why) = browser_tests(&moved, &members) {
                            report(Some(step), false, why);
                        }
                    }
                    continue;
                }
                if found.is_empty() {
                    if scheduling {
                        report(Some(step), false, offline(name));
                        waits = true;
                    } else if !step.approve
                        && recipients.trust.get_by_name(name).is_some_and(|p| p.paused)
                    {
                        let pause = PeerPaused {
                            name: name.clone(),
                            source: PauseSource::You,
                            standby: false,
                        };
                        report(Some(step), false, pause.waiting());
                    } else if !step.approve
                        && recipients
                            .trust
                            .get_by_name(name)
                            .is_some_and(|peer| recipients.workers.contains(&peer.id))
                    {
                        // It can be started by an online step even when it has no connection yet.
                        report(Some(step), false, format!("{name} is not connected"));
                    } else if let Some(holder) = away_holder(own) {
                        waited = Some(holder);
                    } else if super::away::follows_squad(step)
                        && recipients.trust.get_by_name(name).is_some()
                    {
                        // It waits for its peer, then follows its folder's squad (#1943).
                        let minutes = step.pin.move_after.unwrap_or(super::DEFAULT_MOVE_AFTER);
                        report(
                            Some(step),
                            false,
                            format!(
                                "{name} is not connected: the step waits for it, and moves to a \
                                 squad that can run it if {name} stays away for {minutes} \
                                 minute{}",
                                if minutes == 1 { "" } else { "s" }
                            ),
                        );
                    } else {
                        report(Some(step), true, format!("{name} is not connected"));
                    }
                    if !waits && waited.is_none() {
                        continue;
                    }
                }
                found
            }
            Target::Squad(name) => match squads.online(name, peers) {
                None => {
                    report(Some(step), true, format!("there is no squad #{name}"));
                    continue;
                }
                Some(online) => {
                    if name == ANY_SQUAD && !squads.is_any(name) {
                        report(
                            Some(step),
                            false,
                            format!(
                                "#{ANY_SQUAD} is your own squad {ANY_SQUAD}, saved before #{ANY_SQUAD} was built in: it hides the built-in #{ANY_SQUAD} (every peer on your allowlist); remove it (proofkin squad remove {ANY_SQUAD}) to use that one"
                            ),
                        );
                    }
                    if online.is_empty() {
                        let message = if squads.is_any(name) {
                            "no peer can run it: none on your allowlist is connected".to_owned()
                        } else {
                            format!("no member of #{name} is online")
                        };
                        if scheduling
                            && !squad_receivers(name, peers, squads, recipients).is_empty()
                        {
                            report(
                                Some(step),
                                false,
                                format!("{message}: each run waits up to an hour for a member."),
                            );
                            waits = true;
                        } else if let Some(holder) = away_holder(own) {
                            waited = Some(holder);
                        } else {
                            report(Some(step), true, message);
                            continue;
                        }
                    }
                    online
                }
            },
        };
        if holds_m365 {
            let receivers = goes_to(step);
            let mut warned = false;
            for (name, id) in receivers {
                if let Some(refused) = m365_refusal(&name, &id) {
                    m365_refused.push((step.id.clone(), name.clone(), id, refused));
                }
                let own_worker = matches!(recipients.audience_of(&id), Some(Audience::Local));
                let waits_for_worker = ancestors(plan, &step.id)
                    .iter()
                    .any(|a| pending.contains(a));
                if !own_worker && waits_for_worker && !warned {
                    warned = true;
                    let answered = ancestors(plan, &step.id)
                        .iter()
                        .any(|a| plan.steps.iter().any(|s| &s.id == a && s.is_workiq()));
                    let message = if answered {
                        format!(
                            "{name} gets a Work IQ answer from a @workiq step: its labels are known when the plan runs, and checked when the step is sent; an answer with a citation that has no label stays on this machine"
                        )
                    } else {
                        format!(
                            "{name} gets Microsoft 365 content from a workiq= step on one of your own workers: its labels are known when the plan runs, and checked when the step is sent"
                        )
                    };
                    report(Some(step), false, message);
                }
            }
        }
        // Work stays on company-managed machines (#2311): never pinned to a member whose
        // machine isn't, for Microsoft 365 content, a work repository's folder there, the
        // results of a step in one or the text of its issue, with a fallback squad or not.
        if matches!(step.target, Target::Peer(_)) {
            for peer in &candidates {
                let not_own =
                    super::own_peer::refusal(step, peer, recipients, squads).or_else(|| {
                        super::managed::not_own(&peer.id, recipients, &carries)
                            .map(|why| format!("{} is {why}", peer.name))
                    });
                if let Some(why) = not_own {
                    report(Some(step), true, why);
                }
                if let Some(why) = super::managed::pinned_refusal(step, peer, recipients, &carries)
                {
                    report(Some(step), true, why);
                }
            }
        }
        // Why an offline peer may not have the step. A machine no hello told of yet may turn out
        // to be company-managed.
        let refused_offline = |name: &str, id: &EndpointId| {
            super::own_peer::pinned_off(step, name, id, recipients, squads).or_else(|| {
                let why = if recipients.trust.management_by_id(id) == Management::Unknown {
                    super::managed::not_own(id, recipients, &carries)
                } else {
                    super::managed::offline_refusal(step, id, peers, recipients, &carries)
                };
                why.map(|why| format!("{name} is {why}"))
            })
        };
        // The offline member holding its branch, if it may have the step once it is back.
        let allowed_holder = || {
            away_holder(own).filter(|holder| {
                let peer = recipients.trust.get_by_name(&holder.peer);
                peer.is_some_and(|peer| {
                    refused_offline(&peer.name, &peer.id).is_none()
                        && m365_refusal(&peer.name, &peer.id).is_none()
                })
            })
        };
        // The step waits for `holder`, the only member it goes to: what the others may not
        // receive doesn't stop it. One that makes the branch again is checked when it is sent.
        let mut wait_for = |holder: &Holder| {
            m365_refused.retain(|(refused, ..)| refused != &step.id);
            holder_notes.push(waits_for_holder(own, holder));
        };
        if let Some(holder) = &waited {
            if allowed_holder().is_some() {
                wait_for(holder);
            } else if let Some(peer) = recipients.trust.get_by_name(&holder.peer) {
                if let Some(why) = refused_offline(&peer.name, &peer.id) {
                    report(Some(step), true, why);
                }
                // The members of a squad had theirs above.
                if matches!(step.target, Target::Peer(_))
                    && let Some(refused) = m365_refusal(&peer.name, &peer.id)
                {
                    m365_refused.push((step.id.clone(), peer.name.clone(), peer.id, refused));
                }
            }
            continue;
        }
        if waits {
            // Refused only when no peer it waits for may have it.
            let receivers = goes_to(step);
            let refused: Vec<String> = receivers
                .iter()
                .filter_map(|(name, id)| refused_offline(name, id))
                .collect();
            if !refused.is_empty() && refused.len() == receivers.len() {
                report(Some(step), true, refused.join("; "));
            }
            continue;
        }
        if step.approve {
            continue;
        }
        // The owner's knowledge it would take to a peer outside its sharing scope (#1551).
        let receivers = may_run_on(step, peers, squads, recipients);
        for message in
            super::sharing::scope_warnings(step, kb, skills, &receivers, recipients, squads)
        {
            report(Some(step), false, message);
        }
        let (mut able, mut reasons) = (Vec::new(), Vec::new());
        for &peer in &candidates {
            match unable(step, peer).or_else(|| routes.refusal(step, peer, None)) {
                Some(why) => reasons.push(why),
                None => able.push(peer),
            }
        }
        if able.is_empty() {
            let but_for_branch = candidates.iter().any(|p| unable(step, p).is_none());
            if scheduling
                && let Some(name) =
                    routes.offline_holder(step, &recipients.trust, peers, but_for_branch)
            {
                report(Some(step), false, offline(name));
                continue;
            }
            if let Some(holder) = allowed_holder() {
                wait_for(&holder);
                continue;
            }
            let reasons = reasons.join("; ");
            // Only the agent's MCP servers stand in the way: say so.
            let message = match &step.agent {
                Some(agent) if candidates.iter().any(|p| unable(own, p).is_none()) => {
                    format!("agent {agent} can't work here: {reasons}")
                }
                _ if matches!(&step.target, Target::Squad(name) if squads.is_any(name)) => {
                    format!("no peer can run it: {reasons}")
                }
                _ => reasons,
            };
            report(Some(step), true, message);
        } else if let Some(note) = pull_request_routing_note(step, &candidates) {
            report(Some(step), false, note);
        }
        // Placement skips the members whose machines aren't company-managed for work that stays
        // on managed machines (#2311): it can't run when that is every member that can run it.
        if let Target::Squad(name) = &step.target {
            let kept: Vec<String> = able
                .iter()
                .filter_map(|peer| {
                    let why = super::managed::refusal(step, peer, recipients, &carries)?;
                    Some(format!("{} skipped: {why}", peer.name))
                })
                .collect();
            if !kept.is_empty() && kept.len() == able.len() {
                if let Some(holder) = allowed_holder() {
                    wait_for(&holder);
                    continue;
                }
                let is = match kept_own {
                    true => "is one of your own peers on a managed machine",
                    false => "is on a managed machine",
                };
                report(
                    Some(step),
                    true,
                    format!(
                        "no online member of #{name} that can run it {is}: {}",
                        kept.join("; ")
                    ),
                );
            }
        }
        if let Some(why) = checks_own_work(plan, step, &able, peers, squads, skills) {
            report(Some(step), false, why);
        }
        if let Some(why) = toolchain_warning(step, &able) {
            report(Some(step), false, why);
        }
        if let Some(why) = browser_tests(step, &able) {
            report(Some(step), false, why);
        }
        if !placeable(step, &eligible(step, &able)).is_empty() {
            placed.insert(step.id.clone());
        }
        if let Some(why) = repository_skills_warning(&repository_only, &able) {
            report(Some(step), false, why);
        }
        if let Some(why) = labels_warning(&step.labels, &able) {
            report(Some(step), false, why);
        }
        if let Some(why) = super::pull_requests::azure_reviewers_warning(step, &able) {
            report(Some(step), false, why);
        }
        // A squad can run the step if any eligible member offers the settings together: the
        // check refuses a step whose model or effort no member offers (#2269).
        let model_peers = if able.is_empty() { &candidates } else { &able };
        if !step.runs_model() || model_peers.iter().any(|p| offers_step(p, step)) {
            continue;
        }
        let mut refused = false;
        if let Some(model) = &step.model {
            let refusing: Vec<String> = model_peers
                .iter()
                .filter_map(|p| model_not_offered(p, step.provider, model))
                .collect();
            if refusing.len() == model_peers.len() {
                refused = true;
                report(
                    Some(step),
                    true,
                    format!(
                        "model={model} would be refused for {}: {}",
                        step.provider,
                        refusing.join("; ")
                    ),
                );
            }
        }
        if let Some(effort) = &step.effort {
            let refusing: Vec<String> = model_peers
                .iter()
                .filter_map(|p| effort_not_offered(p, step.provider, effort))
                .collect();
            if refusing.len() == model_peers.len() {
                refused = true;
                let model = step.model.as_ref().map(|m| format!(" with model={m}"));
                report(
                    Some(step),
                    true,
                    format!(
                        "effort={effort}{} would be refused for {}: {}",
                        model.unwrap_or_default(),
                        step.provider,
                        refusing.join("; ")
                    ),
                );
            }
        }
        if !refused && let (Some(model), Some(effort)) = (&step.model, &step.effort) {
            report(
                Some(step),
                true,
                format!(
                    "model={model} and effort={effort} would be refused for {}: no eligible squad member offers both",
                    step.provider
                ),
            );
        }
    }
    problems.extend(m365_problems(plan, kb, &m365_refused));
    // Each claim needs a step that can prove it: one with checks, or a sign-off.
    for claim in &plan.claims {
        let mut warn =
            |step: Option<&Step>, code: &'static str, message: String, fixes: Vec<Fix>| {
                problems.push(Problem {
                    step: step.map(|s| s.id.clone()),
                    claim: Some(claim.id.clone()),
                    code: Some(code),
                    error: false,
                    info: false,
                    details: Vec::new(),
                    message,
                    fixes,
                })
            };
        if claim.text == TODO_CLAIM {
            warn(
                None,
                "todo-claim",
                format!(
                    "claim {} still says \"{TODO_CLAIM}\": say what must be true",
                    claim.id
                ),
                Vec::new(),
            );
        }
        let proving: Vec<&Step> = plan
            .steps
            .iter()
            .filter(|s| s.claims.contains(&claim.id))
            .collect();
        if proving.is_empty() {
            warn(
                None,
                "unproven-claim",
                format!(
                    "Nothing proves {0}, so it will end unverified. Give it to a sign-off or to a step with a check (claims={0} verify=...), or remove it.",
                    claim.id
                ),
                unproven_fixes(plan, claim),
            );
        }
        let signoff = proving.iter().find(|s| s.approve);
        // A team step is proven by its team run's own claims.
        for step in proving
            .iter()
            .filter(|s| !s.approve && s.team.is_none() && s.checks.is_empty())
        {
            let outcome = match signoff {
                Some(s) => format!(
                    "so {} will end unverified even if the sign-off {} is approved",
                    claim.id, s.id
                ),
                None => format!("so {} can only end unverified", claim.id),
            };
            warn(
                Some(step),
                "unchecked-claim",
                format!(
                    "{} claims {} but nothing checks its work, {outcome}. Only a check the peer runs (verify=) or a sign-off can prove a claim.",
                    step.id, claim.id
                ),
                unchecked_fixes(plan, peers, step, &claim.id),
            );
        }
    }
    problems.extend(machine_budget_warnings(plan, peers, squads));
    // Steps asking for runs on a system no peer they may run on runs (#1781).
    problems.extend(super::os_runs::warnings(plan, peers, squads, recipients));
    // Reviews told to change nothing whose checks can fail (#2531).
    problems.extend(super::review_fixes::plan_notes(plan));
    problems.extend(whole_answer_patterns(plan));
    if scheduling {
        problems.extend(unjudged_schedule(plan));
    }
    problems.extend(owner_keeps_notes(plan, peers, squads, recipients));
    problems.extend(review_notes);
    problems.extend(releases_shown);
    problems.extend(holder_notes);
    (problems, placed)
}

/// The warning for `plan`, to run on a schedule, when nothing in it can fail a run whose model
/// answered without doing its work (#4569): it has no claims and no step with `expect=`. None
/// for a plan no model runs a step of, as none of its steps can have one.
pub(crate) fn unjudged_schedule(plan: &Plan) -> Option<Problem> {
    let judged = !plan.claims.is_empty() || plan.steps.iter().any(|s| s.expect.is_some());
    if judged || !plan.steps.iter().any(Step::runs_model) {
        return None;
    }
    Some(Problem {
        step: None,
        claim: None,
        code: Some("unjudged-schedule"),
        error: false,
        info: false,
        details: Vec::new(),
        message: "nothing in this plan can tell a run that did its work from one that didn't: \
                  add expect= to its step"
            .to_owned(),
        fixes: Vec::new(),
    })
}

/// A warning for each step whose `expect=` has no `*`: only an answer of just those words
/// matches it, which is seldom what is meant (#4569).
fn whole_answer_patterns(plan: &Plan) -> impl Iterator<Item = Problem> {
    plan.steps.iter().filter_map(|step| {
        let pattern = step.expect.as_ref().filter(|p| !p.contains('*'))?;
        Some(Problem {
            step: Some(step.id.clone()),
            claim: None,
            code: Some("expect-whole-answer"),
            error: false,
            info: false,
            details: Vec::new(),
            message: format!(
                "expect={pattern} must match the whole answer, not a word in it: a word anywhere \
                 in the answer is expect=*word*"
            ),
            fixes: Vec::new(),
        })
    })
}

/// Says of each pull request step and each of the owner's sign-offs when the setting of the
/// plan's project or of a repository keeps it with the owner (#4620), whether or not the plan
/// says so too: a note, as the setting holds anyway. A setting that can't be read is a warning.
fn owner_keeps_notes(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
    recipients: &Recipients,
) -> Vec<Problem> {
    let Some(owner) = recipients.owner.as_deref() else {
        return Vec::new();
    };
    let signs_off =
        |step: &Step| step.approve && matches!(&step.target, Target::Peer(name) if name == "me");
    let sign_offs = if plan.steps.iter().any(signs_off) {
        Settings::of_sign_offs(owner, plan, &[], peers, Some(squads)).sign_offs_kept()
    } else {
        None
    };
    let note = |step: &Step| {
        let kept = if step.pr {
            Settings::of_merge(owner, plan, step, peers, squads).merges_kept()?
        } else if signs_off(step) {
            sign_offs.clone()?
        } else {
            return None;
        };
        Some(Problem {
            step: Some(step.id.clone()),
            claim: None,
            code: Some("owner-keeps"),
            error: false,
            info: !kept.unread,
            details: Vec::new(),
            message: kept.why,
            fixes: Vec::new(),
        })
    };
    plan.steps.iter().filter_map(note).collect()
}

/// Warnings for steps that can run at once on one machine's agents, more of them than its
/// task budget lets run: the others wait there for a free slot. A step runs on a machine when
/// it names a peer there, or every member of its squad that can run it is there. Steps at the
/// same depth of `after=` can run at once.
fn machine_budget_warnings(plan: &Plan, peers: &[PeerInfo], squads: &SquadStore) -> Vec<Problem> {
    fn machine_of(peer: &PeerInfo) -> Option<String> {
        peer.machine.as_ref().map(|m| m.id.clone())
    }
    let lands_on = |step: &Step| -> Option<String> {
        if step.approve
            || step.is_workiq()
            || step.availability.is_some()
            || step.applies_changes().is_some()
        {
            return None;
        }
        match &step.target {
            Target::Peer(name) => machine_of(peers.iter().find(|p| &p.name == name)?),
            Target::Squad(name) => {
                let able: Vec<&PeerInfo> = squads
                    .online(name, peers)?
                    .into_iter()
                    .filter(|p| unable(step, p).is_none())
                    .collect();
                let first = machine_of(able.first()?)?;
                able.iter()
                    .all(|p| machine_of(p).as_ref() == Some(&first))
                    .then_some(first)
            }
            Target::Workiq => None,
        }
    };
    let mut depth: HashMap<&str, usize> = HashMap::new();
    for _ in 0..plan.steps.len() {
        for step in &plan.steps {
            let level = step
                .after
                .iter()
                .map(|dep| depth.get(dep.as_str()).map_or(1, |level| level + 1))
                .max()
                .unwrap_or(0);
            depth.insert(step.id.as_str(), level);
        }
    }
    let mut together: BTreeMap<(usize, String), Vec<&Step>> = BTreeMap::new();
    for step in &plan.steps {
        if let Some(machine) = lands_on(step) {
            let level = depth.get(step.id.as_str()).copied().unwrap_or(0);
            together.entry((level, machine)).or_default().push(step);
        }
    }
    let mut warnings = Vec::new();
    for ((_, machine), steps) in together {
        let agents: Vec<&PeerInfo> = peers
            .iter()
            .filter(|p| machine_of(p).as_deref() == Some(machine.as_str()))
            .collect();
        let reported = agents
            .iter()
            .filter_map(|p| p.machine.as_ref()?.task_budget)
            .min();
        let budget = reported.unwrap_or_else(|| {
            agents
                .iter()
                .map(|p| {
                    p.load
                        .map_or(crate::agent::MAX_CONCURRENT_TASKS as u32, |load| load.slots)
                })
                .sum()
        });
        if steps.len() as u32 <= budget {
            continue;
        }
        let ids: Vec<&str> = steps.iter().map(|s| s.id.as_str()).collect();
        let names: Vec<&str> = agents.iter().map(|p| p.name.as_str()).collect();
        warnings.push(Problem {
            step: Some(steps[0].id.clone()),
            claim: None,
            code: None,
            error: false,
            info: false,
            details: Vec::new(),
            message: format!(
                "steps {} can run at once on one machine ({}), more than its task budget of {budget}: the others wait there for a free slot",
                ids.join(", "),
                names.join(", ")
            ),
            fixes: Vec::new(),
        });
    }
    warnings
}

pub(crate) fn admits_step(peer: &PeerInfo, step: &Step) -> bool {
    peer.models
        .get(&step.provider)
        .is_none_or(|choice| choice.admits(step.model.as_deref(), step.effort.as_deref()))
}

/// Whether `peer` offers what `step` asks for (#2269): its model, one its owner allows and its
/// account lists (Copilot lists its models), at its reasoning effort, one its owner allows.
pub(super) fn offers_step(peer: &PeerInfo, step: &Step) -> bool {
    let model = step.model.as_deref();
    let effort = step.effort.as_deref();
    model.is_none_or(|m| model_not_offered(peer, step.provider, m).is_none())
        && effort.is_none_or(|e| effort_not_offered(peer, step.provider, e).is_none())
}

/// Why `peer` doesn't offer `provider`'s model `model`: its owner doesn't allow it, or its
/// account's model list doesn't have it. None where it does, or may (no list is known).
fn model_not_offered(peer: &PeerInfo, provider: Provider, model: &str) -> Option<String> {
    let choice = crate::models::choice(&peer.models, provider);
    if !choice.allows(model) {
        return Some(format!(
            "{} allows only {}",
            peer.name,
            choice.allowed.join(", ")
        ));
    }
    let listed = peer.offers.get(&provider)?;
    let model = model.trim();
    if listed.iter().any(|m| m.id.eq_ignore_ascii_case(model)) {
        return None;
    }
    Some(if listed.is_empty() {
        format!("{}'s {provider} model list is empty", peer.name)
    } else {
        format!("{}'s {provider} model list doesn't have it", peer.name)
    })
}

/// Why `peer` doesn't offer reasoning effort `effort` for `provider`: its owner doesn't allow it.
fn effort_not_offered(peer: &PeerInfo, provider: Provider, effort: &str) -> Option<String> {
    let choice = crate::models::choice(&peer.models, provider);
    (!choice.allows_effort(effort))
        .then(|| format!("{} allows only {}", peer.name, choice.efforts.join(", ")))
}

/// Of the squad members that can run `step` (`able`), the ones it goes to: those that
/// allow its model and reasoning effort (their hello says which; one that doesn't say
/// allows any), as the others would turn it down; all of them if none does.
pub(super) fn allowing<'a>(step: &Step, able: Vec<&'a PeerInfo>) -> Vec<&'a PeerInfo> {
    if able.iter().any(|p| admits_step(p, step)) {
        able.into_iter().filter(|p| admits_step(p, step)).collect()
    } else {
        able
    }
}

/// What the card and result of a step that checks another step's work say when it ran on
/// `peer`, the peer that made that work.
pub(super) fn same_peer_note(peer: &str) -> String {
    format!("checked by the same peer that made the work ({peer}): no other member could run it")
}

/// A step whose work `step` applies and checks, rather than building on it for a new issue.
/// A fan-in builds on the work of the several steps it applies (#2309): it checks none.
pub(super) fn checked_step<'a>(plan: &'a Plan, step: &Step) -> Option<&'a Step> {
    let [source] = step.apply.as_slice() else {
        return None;
    };
    let made = plan.steps.iter().find(|s| &s.id == source)?;
    if let Some(issue) = &step.issue {
        let prior = made.issue.as_ref()?;
        if !issue.same(prior, plan.tracking_repo(), plan.tracking_host()) {
            return None;
        }
    }
    Some(made)
}

/// The folder `step` runs in, as `peer` shares it, if it does.
fn step_share<'a>(step: &Step, peer: &'a PeerInfo) -> Option<&'a crate::shares::ShareInfo> {
    let share = step.share.as_deref()?;
    peer.shares.iter().find(|s| s.name == share)
}

/// Why `peer` can't pass `step`'s checks in its folder, as it told: its Rust toolchain's
/// warning when that holds work back (see [`crate::protocol::ShareToolchain::holds_back`]),
/// then each missing or too old tool's (issue #1154). Empty when nothing holds it back.
pub(super) fn checks_held_back(step: &Step, peer: &PeerInfo) -> Vec<String> {
    let Some(folder) = step_share(step, peer) else {
        return Vec::new();
    };
    let rust = folder
        .toolchain
        .iter()
        .filter(|t| t.holds_back(&step.checks))
        .filter_map(crate::protocol::ShareToolchain::warning);
    let tools = folder
        .tools
        .iter()
        .filter(|t| t.holds_back(&step.checks))
        .filter_map(crate::protocol::ShareTool::warning);
    rust.chain(tools).collect()
}

/// The plan check's warning for a step whose `verify=` names a check that will fail wherever
/// it can run (`able`): on each of those peers, the folder's Rust toolchain is too old,
/// doesn't answer or lacks a component the check uses, or a tool the check needs is missing
/// or too old (issue #1154).
fn toolchain_warning(step: &Step, able: &[&PeerInfo]) -> Option<String> {
    let share = step.share.as_deref()?;
    if step.checks.is_empty() || able.is_empty() {
        return None;
    }
    let fails = |failing: &[String]| failing.iter().any(|c| step.checks.contains(c));
    let failing = able
        .iter()
        .map(|peer| {
            let folder = step_share(step, peer)?;
            let rust = folder
                .toolchain
                .iter()
                .filter(|t| fails(&t.failing))
                .filter_map(crate::protocol::ShareToolchain::warning);
            let tools = folder
                .tools
                .iter()
                .filter(|t| fails(&t.failing))
                .filter_map(crate::protocol::ShareTool::warning);
            let why: Vec<String> = rust.chain(tools).collect();
            (!why.is_empty()).then(|| format!("{}'s '{share}': {}", peer.name, why.join("; ")))
        })
        .collect::<Option<Vec<String>>>()?;
    let (on, machines) = if failing.len() == 1 {
        ("on", "its machine")
    } else {
        ("on every peer that can run it:", "their machines")
    };
    Some(format!(
        "verify={} will fail {on} {}; on {machines}, proofkin doctor --profile <its profile> \
         names the fix",
        step.checks.join(","),
        failing.join("; ")
    ))
}

/// Stands for the files of a folder a step names, as the reader of the files a step changes
/// counts no folder.
const ANY_FILE: &str = "any-file.js";

/// The file or folder in `ui/` or `e2e/` that the text of model step `step` says it changes (see
/// [`super::waits::files_changed`]), when the step doesn't ask for check `e2e` yet (#5195). None
/// for a step that only reads one, or changes nothing. The plan's draft adds the check to these
/// steps, and the plan check warns of them where no worker has it.
pub(crate) fn browser_files_changed(step: &Step) -> Option<String> {
    if !step.runs_model()
        || step.read_only
        || step.checks.iter().any(|check| check == crate::e2e::CHECK)
        || super::review_fixes::changes_nothing(step)
    {
        return None;
    }
    let words = step.own_text().split_inclusive(char::is_whitespace);
    let text: String = words.map(folder_as_file).collect();
    let file = super::waits::files_changed(&text)
        .into_iter()
        .find(|file| in_browser_folder(file))?;
    Some(file.strip_suffix(ANY_FILE).unwrap_or(&file).to_owned())
}

fn in_browser_folder(path: &str) -> bool {
    path.starts_with("ui/") || path.starts_with("e2e/")
}

/// `word`, with [`ANY_FILE`] of its folder in place of a folder or a pattern in `ui/` or `e2e/`
/// (`ui/app/`, `e2e/**`).
fn folder_as_file(word: &str) -> Cow<'_, str> {
    let path = word
        .trim_start_matches(|c: char| !c.is_alphanumeric() && c != '.')
        .trim_end_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '/' | '\\' | '*'));
    let plain = path.replace('\\', "/");
    let plain = plain.trim_start_matches("./");
    let named = plain.split('*').next().unwrap_or_default();
    match named.rsplit_once('/') {
        Some((folder, _))
            if in_browser_folder(plain) && (plain.ends_with('/') || plain.contains('*')) =>
        {
            Cow::Owned(word.replacen(path, &format!("{folder}/{ANY_FILE}"), 1))
        }
        _ => Cow::Borrowed(word),
    }
}

/// The plan check's warning for a step that changes `ui/` or `e2e/` ([`browser_files_changed`])
/// when none of the members that may take it (`eligible`) can run its folder's `e2e` check, so
/// no worker runs its browser tests (#5195). None for a step that asks for the check itself:
/// one no member has is an error ([`unable`]). None too without an eligible member, as what
/// keeps them off is said already.
fn browser_tests_warning(step: &Step, eligible: &[&PeerInfo]) -> Option<String> {
    use crate::e2e::CHECK;
    let folder = step.share.as_deref()?;
    if eligible.is_empty() {
        return None;
    }
    let file = browser_files_changed(step)?;
    let mut checked = step.clone();
    checked.checks.push(CHECK.to_owned());
    if eligible.iter().any(|peer| unable(&checked, peer).is_none()) {
        return None;
    }
    let names: Vec<String> = eligible.iter().map(|peer| peer.name.clone()).collect();
    Some(format!(
        "it changes {file}, but no worker it can go to can run check {CHECK} in folder \
         '{folder}' ({}), so none runs its browser tests. The step runs without them; to have \
         them run, the folder's owner gives it full access and the check (share add --check \
         {CHECK}=COMMAND), then add {CHECK} to the step's verify=",
        names_in_words(&names)
    ))
}

/// The plan check's warning for a step that checks the work of the step it applies
/// (`apply=`) on the peer that made it: both name the same peer, or only one member of its
/// squad can run it (of those in `able`, the ones it would go to), and that member can run
/// the other step too.
fn checks_own_work(
    plan: &Plan,
    step: &Step,
    able: &[&PeerInfo],
    peers: &[PeerInfo],
    squads: &SquadStore,
    skills: &Skills,
) -> Option<String> {
    let made = checked_step(plan, step)?;
    if able.is_empty() || step.is_workiq() || made.is_workiq() {
        return None;
    }
    let same = |peer: &str| {
        format!(
            "step {} checks the work of {} on the same peer ({peer})",
            step.id, made.id
        )
    };
    match &step.target {
        Target::Peer(name) if made.target == step.target => {
            Some(format!("{}: name another peer, or use a squad", same(name)))
        }
        Target::Squad(squad) => {
            let pool = allowing(step, able.to_vec());
            let [only] = pool[..] else {
                return None;
            };
            let agented = with_agent(made, plan, skills);
            let made = agented.as_ref().unwrap_or(made);
            let could_make = match &made.target {
                Target::Peer(name) => *name == only.name,
                Target::Squad(other) => squads
                    .online(other, peers)
                    .is_some_and(|members| members.iter().any(|p| p.name == only.name)),
                Target::Workiq => false,
            };
            if could_make && unable(made, only).is_none() {
                let by = &only.name;
                Some(format!("{}: only {by} in #{squad} can run it", same(by)))
            } else {
                None
            }
        }
        Target::Peer(_) | Target::Workiq => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::with_mark;
    use crate::llm::Access;
    use crate::owner_keeps::tests::{change, free_boss, set_project, set_repo, setting};
    use crate::owner_keeps::{DelegateKept, MergeKept};
    use crate::plan::testing::{
        any_peer, checked_peers, machine_with, missing_pnpm, rust_toolchain, told_machine,
        worktree_peers,
    };
    use crate::plan::{NamedIssue, Squad};
    use crate::profile::{PlanMerge, Profile};
    use crate::repo_settings::RepoKeeps;
    use crate::shares::ShareInfo;
    use crate::trust::TrustStore;

    #[test]
    fn steps_name_their_model_or_take_their_agents_and_the_check_refuses_one_no_peer_offers() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        skills
            .add_agent(
                "arch",
                "---\ndescription: Architect\nmodel: claude-opus-5.5\n---\nDesign it.",
            )
            .unwrap();
        let plan = Plan::parse(
            "a @x model=gpt-5.5 Build it\nb @x agent=arch Design it\nc @x agent=arch model=gpt-5.5 Design it fast\nd @x Plain",
        )
        .unwrap();
        assert_eq!(plan.steps[0].model.as_deref(), Some("gpt-5.5"));
        // A step with an agent and no model of its own runs on the agent's.
        let ready = plan.prepare(&kb, &skills).unwrap();
        let models: Vec<Option<&str>> = ready.steps.iter().map(|s| s.model.as_deref()).collect();
        assert_eq!(
            models,
            [
                Some("gpt-5.5"),
                Some("claude-opus-5.5"),
                Some("gpt-5.5"),
                None
            ]
        );
        let fails = |text: &str, expected: &str| {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(expected), "{text}: {err}");
        };
        fails("a @x model=a model=b do", "model= is given twice");
        fails("a @x model=`x` do", "model= needs a model's name");
        fails("ok approve @me model=x Fine", "is a person's sign-off");
        fails("t team @lead:app model=x Do", "is a team step");
        fails("w @workiq model=x Ask", "is answered by Work IQ");
        // effort= names one of the reasoning efforts, once, on steps a model runs.
        let effort = Plan::parse("a @x model=gpt-5.5 effort=MAX Build it\nb @x Plain").unwrap();
        assert_eq!(effort.steps[0].effort.as_deref(), Some("max"));
        assert_eq!(effort.steps[1].effort, None);
        fails("a @x effort=low effort=max do", "effort= is given twice");
        fails(
            "a @x effort=turbo do",
            "effort= needs a reasoning effort (minimal, low, medium, high, xhigh, max)",
        );
        fails(
            "ok approve @me effort=max Fine",
            "effort= is for steps a model runs",
        );
        fails("t team @lead:app effort=max Do", "is a team step");

        // The check refuses a step whose peer says it doesn't allow the model (#2269).
        let mut models = crate::models::Models::new();
        crate::models::set_allowed(&mut models, Provider::Copilot, &["gpt-5.5".into()]).unwrap();
        let peer = PeerInfo {
            name: "x".into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: vec![ShareInfo {
                name: "data".into(),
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
            models,
            offers: Default::default(),
            refusals: Vec::new(),
        };
        let problems = preflight(
            &plan,
            std::slice::from_ref(&peer),
            &SquadStore::default(),
            &kb,
            &skills,
            &Recipients::default(),
        );
        let about_models: Vec<(Option<&str>, bool, &str)> = problems
            .iter()
            .filter(|p| p.message.contains("model="))
            .map(|p| (p.step.as_deref(), p.error, p.message.as_str()))
            .collect();
        assert_eq!(
            about_models,
            [(
                Some("b"),
                true,
                "model=claude-opus-5.5 would be refused for copilot: x allows only gpt-5.5"
            )]
        );
        // And when it doesn't allow the reasoning effort.
        let mut efforts = crate::models::Models::new();
        crate::models::set_efforts(
            &mut efforts,
            Provider::Copilot,
            &["low".into(), "medium".into()],
        )
        .unwrap();
        let deep = Plan::parse("e @x effort=max Think hard\nf @x effort=low Quick").unwrap();
        let problems = preflight(
            &deep,
            &[PeerInfo {
                models: efforts,
                ..peer
            }],
            &SquadStore::default(),
            &kb,
            &skills,
            &Recipients::default(),
        );
        let about_efforts: Vec<(Option<&str>, bool, &str)> = problems
            .iter()
            .filter(|p| p.message.contains("effort="))
            .map(|p| (p.step.as_deref(), p.error, p.message.as_str()))
            .collect();
        assert_eq!(
            about_efforts,
            [(
                Some("e"),
                true,
                "effort=max would be refused for copilot: x allows only low, medium"
            )]
        );
    }

    #[test]
    fn plan_check_refuses_model_defaults_no_peer_offers_and_warns_of_unused_ones() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let peer = PeerInfo {
            name: "x".into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: vec![ShareInfo {
                name: "data".into(),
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
            models: BTreeMap::from([(
                Provider::Copilot,
                crate::models::ModelChoice {
                    allowed: vec!["gpt-5.5".into()],
                    efforts: vec!["low".into()],
                    ..Default::default()
                },
            )]),
            offers: Default::default(),
            refusals: Vec::new(),
        };
        let check = |text: &str| {
            preflight(
                &Plan::parse(text).unwrap(),
                std::slice::from_ref(&peer),
                &SquadStore::default(),
                &kb,
                &skills,
                &Recipients::default(),
            )
        };
        let problems = check(
            "model: claude-sonnet-5.5\neffort: high\na @x Do it\nb @x model=gpt-5.5 effort=low Check it",
        );
        // The plan's model and effort, which x doesn't allow, are refused on the step that
        // takes them (#2269).
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems
                .iter()
                .all(|p| p.error && p.step.as_deref() == Some("a"))
        );
        assert!(problems[0].message.contains("model=claude-sonnet-5.5"));
        assert!(problems[1].message.contains("effort=high"));
        for body in [
            "ok approve @me Approve it",
            "a @x model=gpt-5.5 effort=low Do it",
        ] {
            let problems = check(&format!("model: ignored\neffort: high\n{body}"));
            assert_eq!(problems.len(), 2, "{problems:?}");
            assert!(problems.iter().all(|p| !p.error && p.step.is_none()));
            assert!(problems[0].message.starts_with("model: has no model step"));
            assert!(problems[1].message.starts_with("effort: has no model step"));
        }
    }

    /// Models `ids`, as a Copilot account lists them.
    fn copilot_lists(ids: &[&str]) -> crate::models::Offers {
        let offered = |id: &&str| crate::models::Offered {
            id: (*id).into(),
            name: (*id).into(),
            ..Default::default()
        };
        BTreeMap::from([(Provider::Copilot, ids.iter().map(offered).collect())])
    }

    /// Issue #2269: the check refuses a model step whose model or reasoning effort no member of
    /// its target offers: a model a member's owner doesn't allow or its Copilot account's model
    /// list doesn't have (an empty list has none), an effort its owner doesn't allow, or a model
    /// and an effort no one member offers together; the plan's count as the step's. A squad
    /// step that one member offers them on passes, and so does a model on a member whose model
    /// list isn't known.
    #[test]
    fn a_step_whose_model_or_effort_no_member_of_its_target_offers_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let mut w1 = any_peer("w1", vec![Provider::Copilot], &["app"]);
        w1.offers = copilot_lists(&["claude-opus-5.5", "gpt-5.5"]);
        let efforts = ["low".to_owned(), "high".to_owned()];
        crate::models::set_efforts(&mut w1.models, Provider::Copilot, &efforts).unwrap();
        let mut w2 = any_peer("w2", vec![Provider::Copilot], &["app"]);
        w2.offers = copilot_lists(&["claude-sonnet-5.5"]);
        let mut w3 = any_peer("w3", vec![Provider::Copilot], &["app"]);
        w3.offers = copilot_lists(&[]);
        let w4 = any_peer("w4", vec![Provider::Copilot], &["app"]);
        let peers = [w1, w2, w3, w4];
        let mut squads = SquadStore::default();
        let members = vec!["w1".into(), "w2".into()];
        squads.set("devs", members).unwrap();
        let refused = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            preflight(&plan, &peers, &squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .filter(|p| p.error)
                .map(|p| format!("{}: {}", p.step.unwrap_or_default(), p.message))
                .collect::<Vec<_>>()
        };
        for offered in [
            "a #devs:app model=claude-opus-5.5 effort=high Do it",
            "a #devs:app model=claude-sonnet-5.5 effort=max Do it",
            "a @w4:app model=o9 effort=max Do it",
        ] {
            assert_eq!(refused(offered), Vec::<String>::new(), "{offered}");
        }
        let list = |peer: &str| format!("{peer}'s copilot model list");
        for (text, said) in [
            (
                "a @w1:app model=claude-sonnet-5.5 Do it",
                format!(
                    "model=claude-sonnet-5.5 would be refused for copilot: {} doesn't have it",
                    list("w1")
                ),
            ),
            (
                "a @w3:app model=gpt-5.5 Do it",
                format!(
                    "model=gpt-5.5 would be refused for copilot: {} is empty",
                    list("w3")
                ),
            ),
            (
                "a #devs:app model=o9 Do it",
                format!(
                    "model=o9 would be refused for copilot: {} doesn't have it; {} doesn't have it",
                    list("w1"),
                    list("w2")
                ),
            ),
            (
                "model: o9\na @w1:app Do it",
                format!(
                    "model=o9 would be refused for copilot: {} doesn't have it",
                    list("w1")
                ),
            ),
            (
                "a @w1:app effort=max Do it",
                "effort=max would be refused for copilot: w1 allows only low, high".to_owned(),
            ),
            (
                "a #devs:app model=claude-opus-5.5 effort=max Do it",
                "model=claude-opus-5.5 and effort=max would be refused for copilot: no eligible \
                 squad member offers both"
                    .to_owned(),
            ),
        ] {
            assert_eq!(refused(text), [format!("a: {said}")], "{text}");
        }
    }

    #[test]
    fn words_in_backticks_are_examples_not_misplaced_options() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let squads = SquadStore::default();
        let warned = |task: &str| -> Vec<String> {
            let plan = Plan::parse(&format!("a @alice:app {task}")).unwrap();
            preflight(&plan, &[], &squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .map(|p| p.message)
                .filter(|m| m.contains("task text"))
                .collect()
        };
        assert!(warned("Explain `skill=adr` to the model").is_empty());
        assert!(warned("Explain ``a skill=adr b`` to the model").is_empty());
        assert!(warned("Explain `unclosed skill=adr").is_empty());
        assert_eq!(
            warned("Explain `skill=adr` and verify=test"),
            [
                "verify=test is in the task text, so it isn't used as an option: options go before what to do; put it in backticks if it is an example"
            ]
        );
    }

    /// #4783: `tell=off` after a pull request's title has begun doesn't turn its message off, so
    /// the check says so; as an option, in backticks or in another step's task it says nothing.
    #[test]
    fn the_check_warns_about_tell_off_in_a_pull_requests_title() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let squads = SquadStore::default();
        let warned = |task: &str, title: &str| -> Vec<(Option<String>, bool)> {
            let text = format!("a @bob:app {task}\np after a pr @bob:app {title}");
            let plan = Plan::parse(&text).unwrap();
            preflight(&plan, &[], &squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .filter(|p| p.message.starts_with("tell=off is in the task text"))
                .map(|p| (p.step, p.error))
                .collect()
        };
        assert_eq!(
            warned("Do it", "Ship it tell=off"),
            [(Some("p".to_owned()), false)]
        );
        assert!(warned("Do it", "tell=off Ship it").is_empty());
        assert!(warned("Do it", "Take `tell=off` in plans").is_empty());
        assert!(warned("Explain tell=off in the docs", "Ship it").is_empty());
    }

    /// #2460: a step that tells its task to run `gh issue view` (or another command that needs
    /// the network) gets a warning, as its sandbox can't run it, and the plan still runs; one
    /// that names the command only to say to use the text its task is given instead doesn't.
    #[test]
    fn the_check_warns_about_a_step_that_tells_its_task_to_run_gh() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let squads = SquadStore::default();
        let warned = |step: &str| -> Vec<(bool, String)> {
            let plan = Plan::parse(step).unwrap();
            preflight(&plan, &[], &squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .filter(|p| p.message.contains("needs the network"))
                .map(|p| (p.error, p.message))
                .collect()
        };
        let warning = |command: &str| {
            vec![(
                false,
                format!(
                    "it tells its task to run `{command}`, which needs the network: a task's \
                     sandbox can't run it. Say in the step what it needs instead; its task gets \
                     the text and comments of the plan's issues it works on (issue=#N) or names \
                     (#N)"
                ),
            )]
        };
        for (step, command) in [
            (
                "a @alice:app Read the issue first with `gh issue view 2435 --repo acme/app`. Then fix it.",
                "gh issue view",
            ),
            (
                "a @alice:app Fix #12. Run gh issue view 12 --comments to read what people asked.",
                "gh issue view",
            ),
            (
                "a @alice:app `git fetch origin` and rebase on main",
                "git fetch",
            ),
        ] {
            assert_eq!(warned(step), warning(command), "{step}");
        }
        for step in [
            "a @alice:app Fix #12 from the issue text and comments supplied with this task; don't \
             run `gh issue view`.",
            "a @alice:app Use the issue text you are given instead of `gh issue view`.",
            "a @alice:app Fix #12: its text replaces `gh issue view 12`.",
            "a @alice:app Make the GH badge link to the repository",
            "ok approve @me Run `gh issue view 12` and check the issue is fixed",
        ] {
            assert!(warned(step).is_empty(), "{step}: {:?}", warned(step));
        }
    }

    #[test]
    fn preflight_finds_what_would_fail_before_anything_runs() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let share = |name: &str, access: Access, checks: &[&str], worktrees: bool| ShareInfo {
            name: name.into(),
            access,
            repo: None,
            links_read: true,
            checks: checks.iter().map(|c| (*c).to_owned()).collect(),
            worktrees,
            cargo_lock: false,
            mcp: if worktrees {
                vec!["browser".into()]
            } else {
                vec![]
            },
            mcp_about: Default::default(),
            team: false,
            pull_requests: false,
            pull_request_takeover: false,
            pull_request_approval: false,
            toolchain: None,
            tools: Vec::new(),
            ci_checks: Vec::new(),
            github_check: None,
            task_limit: None,
            tasks: None,
        };
        let peer = |name: &str, shares: Vec<ShareInfo>| PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot, Provider::Codex],
            shares,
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
        };
        let peers = vec![
            peer("alice", vec![share("app", Access::Full, &["test"], true)]),
            peer(
                "bob",
                vec![share("app", Access::WorkspaceWrite, &["test"], false)],
            ),
        ];
        let mut squads = SquadStore::default();
        squads
            .set("qa", vec!["bob".into(), "carol".into()])
            .unwrap();
        let none = Recipients::default();
        let check = |text: &str| {
            preflight(
                &Plan::parse(text).unwrap(),
                &peers,
                &squads,
                &kb,
                &skills,
                &none,
            )
            .into_iter()
            .map(|p| {
                format!(
                    "{}{}: {}",
                    if p.error { "E " } else { "W " },
                    p.step.unwrap_or_default(),
                    p.message
                )
            })
            .collect::<Vec<_>>()
        };
        let good = "claim: C-1 tests pass\nfix @alice:app verify=test skill=implement-change claims=C-1 Fix it\nok after fix approve @me claims=C-1 Approve\nlook @alice:app mcp=browser Open the app";
        assert!(check(good).is_empty(), "{:?}", check(good));
        // An agent's MCP servers must be offered by the step's folder, like its own.
        skills
            .add_agent("web", "---\nmcp-servers: [browser]\n---\nTest the web app.")
            .unwrap();
        assert!(check("a @alice:app agent=web Test it").is_empty());
        let agents = check("b @bob:app agent=web Test it\nc @alice:app agent=ghost Do it");
        assert!(
            agents[0].starts_with(
                "E b: agent web can't work here: folder 'app' on bob offers you no MCP server browser"
            ),
            "{agents:?}"
        );
        let own_too = check("b @bob:app agent=web mcp=db Test it");
        assert!(
            own_too[0].starts_with("E b: folder 'app' on bob offers you no MCP server browser, db"),
            "the step's own servers are missing too: {own_too:?}"
        );
        assert!(
            agents
                .iter()
                .any(|p| p.starts_with("E c: there is no agent 'ghost'")),
            "{agents:?}"
        );
        let spec_on_bob = "s @bob:app verify=spec:spec,spec:trace skill=write-spec Write the spec";
        assert!(
            check(spec_on_bob).iter().all(|p| !p.starts_with("E ")),
            "built-in checks need no owner check or full access: {:?}",
            check(spec_on_bob)
        );
        // A group's name where its checks are meant says what they are called.
        let group = check("s @alice:app verify=spec Check the spec");
        assert!(
            group[0].ends_with(
                "; the built-in spec checks are spec:spec, spec:api, spec:ux, spec:trace (verify=spec:spec,spec:api,spec:ux,spec:trace)"
            ),
            "{group:?}"
        );

        let bad = check(
            "a @zed do\nb @alice:web do\nc @alice:app verify=lint do\nd @bob:app verify=test do\n\
             e after c #qa:app apply=c do\nf #ops do\ng @me do\nh @alice:app skill=nope context=gone do\n\
             i @bob:app mcp=browser do\nj @alice:app using codex mcp=browser do",
        );
        let expect = [
            "E a: zed is not connected",
            "E b: alice shares no folder 'web' with you (it shares: app)",
            "E c: folder 'app' on alice has no check lint (it has: test)",
            "E d: verify= with the folder's own checks needs full access, you have workspace-write in 'app' on bob",
            "E e: apply= needs edit access in a folder shared with --worktrees; 'app' on bob isn't",
            "E f: there is no squad #ops",
            "E g: @me can only approve",
            "E h: there is no skill 'nope'",
            "E h: the knowledge base has no topic 'gone'",
            "E i: folder 'app' on bob offers you no MCP server browser (you may use: none)",
            "E j: mcp= needs copilot or claude",
        ];
        for e in expect {
            assert!(
                bad.iter().any(|b| b.starts_with(e)),
                "missing {e:?} in {bad:#?}"
            );
        }
        let claims = check("claim: C-1 x\nclaim: C-2 y\na @alice:app claims=C-1 do");
        assert!(
            claims
                .iter()
                .any(|c| c.starts_with("W : Nothing proves C-2, so it will end unverified.")),
            "{claims:?}"
        );
        assert!(
            claims.iter().any(|c| c.starts_with(
                "W a: a claims C-1 but nothing checks its work, so C-1 can only end unverified."
            )),
            "{claims:?}"
        );

        // Claim problems come with the changes that fix them.
        let fixes = |text: &str| {
            preflight(
                &Plan::parse(text).unwrap(),
                &peers,
                &squads,
                &kb,
                &skills,
                &none,
            )
            .into_iter()
            .map(|p| (p.step, p.message, p.fixes))
            .collect::<Vec<_>>()
        };
        let remove = |step: &str, option: &str| Edit::Remove {
            step: step.into(),
            option: option.into(),
        };
        let add = |step: &str, option: &str| Edit::Add {
            step: step.into(),
            option: option.into(),
        };
        // A sign-off proves the claim too: the step without checks only spoils it.
        let both = fixes(
            "claim: C-1 x\nstep1 @alice:app claims=C-1 Write it\nreview after step1 approve @me claims=C-1 Check it",
        );
        assert_eq!(both.len(), 1, "{both:?}");
        let (step, message, offered) = &both[0];
        assert_eq!(step.as_deref(), Some("step1"));
        assert!(
            message.contains("so C-1 will end unverified even if the sign-off review is approved"),
            "{message}"
        );
        assert_eq!(
            offered,
            &[
                Fix {
                    label: "Let review prove C-1".into(),
                    edits: vec![remove("step1", "claims=C-1")],
                },
                Fix {
                    label: "Check step1's work with the folder's test check".into(),
                    edits: vec![add("step1", "verify=test")],
                },
            ]
        );
        // No check to offer on bob's folder (not full access); a sign-off after it
        // takes the claim over, or a new one is added.
        let after = fixes("claim: C-1 x\na @bob:app claims=C-1 do\nok after a approve @me Approve");
        assert_eq!(
            after[0].2,
            [Fix {
                label: "Let ok prove C-1".into(),
                edits: vec![remove("a", "claims=C-1"), add("ok", "claims=C-1")],
            }]
        );
        let alone = fixes("claim: C-1 x\nreview @bob:app do\na @bob:app claims=C-1 do");
        assert_eq!(
            alone[0].2,
            [Fix {
                label: "Prove C-1 with your sign-off on a".into(),
                edits: vec![
                    remove("a", "claims=C-1"),
                    Edit::AddLine {
                        after: "a".into(),
                        line: "review-2 after a approve @me claims=C-1 Check the result of a and approve it".into(),
                    },
                ],
            }]
        );
        let unproven = fixes("claim: C-1 x\nclaim: C-2 y\na @alice:app verify=test claims=C-1 do");
        assert_eq!(
            unproven[0].2,
            [
                Fix {
                    label: "Prove C-2 with your sign-off".into(),
                    edits: vec![Edit::AddLine {
                        after: "a".into(),
                        line: "review after a approve @me claims=C-2 Approve if C-2 holds: y"
                            .into(),
                    }],
                },
                Fix {
                    label: "Remove claim C-2".into(),
                    edits: vec![Edit::RemoveClaim {
                        claim: "C-2".into()
                    }],
                },
            ]
        );
        assert_eq!(
            serde_json::to_value(&unproven[0].2[0].edits[0]).unwrap(),
            serde_json::json!({ "do": "add_line", "after": "a", "line": "review after a approve @me claims=C-2 Approve if C-2 holds: y" })
        );
        let late = check("a @alice:app Fix it skill=implement-change");
        assert_eq!(
            late,
            [
                "W a: skill=implement-change is in the task text, so it isn't used as an option: options go before what to do; put it in backticks if it is an example"
            ]
        );
        assert!(check("a @alice:app Set the=value and verify the result").is_empty());
        // The plan editor's placeholders, never typed over.
        let todo = check(
            "claim: C-1 What must be true at the end\na @alice:app verify=test claims=C-1 What to do",
        );
        assert_eq!(
            todo,
            [
                "E a: the task is still \"What to do\": say what the step should do",
                "W : claim C-1 still says \"What must be true at the end\": say what must be true",
            ]
        );
        // Coded, for the plan builder to say on the field instead.
        let coded = |text: &str| {
            preflight(
                &Plan::parse(text).unwrap(),
                &peers,
                &squads,
                &kb,
                &skills,
                &none,
            )
            .into_iter()
            .map(|p| (p.code, p.step, p.claim))
            .collect::<Vec<_>>()
        };
        assert_eq!(
            coded("claim: C-1 What must be true at the end\na @alice:app claims=C-1 What to do"),
            [
                (Some("todo-task"), Some("a".to_owned()), None),
                (Some("todo-claim"), None, Some("C-1".to_owned())),
                (
                    Some("unchecked-claim"),
                    Some("a".to_owned()),
                    Some("C-1".to_owned())
                ),
            ]
        );
    }

    #[test]
    fn squads_require_the_release_for_each_enabled_pull_request_feature() {
        let mut worker = any_peer("worker", vec![Provider::Copilot], &["app"]);
        worker.version = Some("0.34.0".into());
        worker.shares[0].pull_requests = true;
        let mut ship = Plan::parse(
            "build #any:app Work
ship after build pr #any:app",
        )
        .unwrap()
        .steps
        .remove(1);
        for (off, action) in [
            ((false, true, true), "fix CI"),
            ((true, false, true), "update for merge conflicts"),
            ((true, true, false), "fix review comments"),
        ] {
            (ship.ci_off, ship.update_off, ship.comments_off) = off;
            assert_eq!(
                unable(&ship, &worker),
                Some(format!(
                    "worker runs v0.34.0: its pull request step won't {action} (v0.35.0 does)"
                )),
            );
        }
        (ship.ci_off, ship.update_off, ship.comments_off) = (true, true, true);
        assert_eq!(unable(&ship, &worker), None);
        (ship.ci_off, ship.update_off, ship.comments_off) = (false, false, false);
        for version in ["0.35.0", "0.100.0"] {
            worker.version = Some(version.into());
            assert_eq!(unable(&ship, &worker), None, "v{version}");
        }
    }

    /// Issue #1319: the plan check accepts `changed` in `verify=` where the folder can run
    /// it (a worker on v0.56.0 or later, with full access in it), and says why elsewhere.
    #[test]
    fn the_plan_check_accepts_the_changed_check_where_the_folder_can_run_it() {
        let mut worker = any_peer("worker", vec![Provider::Copilot], &["app"]);
        worker.shares[0].access = Access::Full;
        worker.shares[0].checks = vec!["fmt".into(), "clippy".into()];
        let step = Plan::parse("fix @worker:app verify=fmt,clippy,changed Fix it")
            .unwrap()
            .steps
            .remove(0);
        for version in [None, Some("0.56.0"), Some("0.100.0")] {
            worker.version = version.map(str::to_owned);
            assert_eq!(unable(&step, &worker), None, "{version:?}");
        }
        worker.version = Some("0.55.1".into());
        assert_eq!(
            unable(&step, &worker).as_deref(),
            Some("worker runs v0.55.1: it has no check changed (v0.56.0 does)")
        );
        worker.version = None;
        worker.shares[0].access = Access::WorkspaceWrite;
        assert_eq!(
            unable(&step, &worker).as_deref(),
            Some(
                "folder 'app' on worker: check changed runs the folder's tests, so it needs \
                 full access"
            )
        );
    }

    /// Issue #2523: the plan check accepts the built-in `hooks` in `verify=` where the folder
    /// can run it (a worker on v0.56.19 or later, with full access in it), with no folder
    /// check of that name, and says why elsewhere.
    #[test]
    fn the_plan_check_accepts_the_hooks_check_where_the_folder_can_run_it() {
        let mut worker = any_peer("worker", vec![Provider::Copilot], &["app"]);
        worker.shares[0].access = Access::Full;
        worker.shares[0].checks = vec!["fmt".into()];
        let step = Plan::parse("fix @worker:app verify=fmt,hooks Fix it")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(step.checks, ["fmt", "hooks"]);
        for version in [None, Some("0.56.19"), Some("0.100.0")] {
            worker.version = version.map(str::to_owned);
            assert_eq!(unable(&step, &worker), None, "{version:?}");
        }
        worker.version = Some("0.56.18".into());
        assert_eq!(
            unable(&step, &worker).as_deref(),
            Some("worker runs v0.56.18: it has no check hooks (v0.56.19 does)")
        );
        worker.version = None;
        worker.shares[0].checks.clear();
        let only_hooks = Plan::parse("fix @worker:app verify=hooks Fix it")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(unable(&only_hooks, &worker), None);
        worker.shares[0].access = Access::WorkspaceWrite;
        assert_eq!(
            unable(&only_hooks, &worker).as_deref(),
            Some(
                "folder 'app' on worker: check hooks runs the repository's own git hooks, so it \
                 needs full access"
            )
        );
    }

    /// Issue #2523: the whole plan check passes a plan whose model step has `verify=hooks` on a
    /// worker with full access in the folder, though the folder has no check of that name, and
    /// refuses it, saying why, where the worker has less access.
    #[test]
    fn the_plan_check_passes_a_plan_whose_step_has_verify_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let plan = Plan::parse("fix @w:app verify=hooks Fix the parser").unwrap();
        let mut worker = any_peer("w", vec![Provider::Copilot], &["app"]);
        worker.shares[0].access = Access::Full;
        worker.shares[0].checks.clear();
        let check = |peer: &PeerInfo| -> Vec<Problem> {
            let squads = SquadStore::default();
            let peers = std::slice::from_ref(peer);
            preflight(&plan, peers, &squads, &kb, &skills, &Recipients::default())
        };

        let found = check(&worker);
        assert!(found.is_empty(), "{found:?}");

        worker.shares[0].access = Access::WorkspaceWrite;
        let found = check(&worker);
        assert!(
            found.iter().any(|p| p.error
                && p.step.as_deref() == Some("fix")
                && p.message.contains(
                    "check hooks runs the repository's own git hooks, so it needs full access"
                )),
            "{found:?}"
        );
    }

    /// Issue #2618: a step that only reads (`access=read`) goes only to a member whose release
    /// runs its task read-only (v0.56.26 or later); an older one would run it with all the
    /// access it has in the folder.
    #[test]
    fn a_step_that_only_reads_goes_only_to_a_member_that_runs_it_read_only() {
        let mut worker = any_peer("worker", vec![Provider::Copilot], &["app"]);
        worker.shares[0].access = Access::Full;
        let step = Plan::parse("ask @worker:app access=read What does it do?")
            .unwrap()
            .steps
            .remove(0);
        assert!(step.read_only);
        for version in [None, Some("0.56.26"), Some("0.100.0")] {
            worker.version = version.map(str::to_owned);
            assert_eq!(unable(&step, &worker), None, "{version:?}");
        }
        worker.version = Some("0.56.25".into());
        assert_eq!(
            unable(&step, &worker).as_deref(),
            Some(
                "worker runs v0.56.25: it would run its task with all its access in the folder \
                 (v0.56.26 runs a task that only reads read-only)"
            )
        );
        let full = Plan::parse("ask @worker:app What does it do?")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(unable(&full, &worker), None);
    }

    #[test]
    fn the_plan_check_says_whether_any_peer_can_run_an_any_step() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let check = |peers: &[PeerInfo], squads: &SquadStore, text: &str| {
            let plan = Plan::parse(text).unwrap();
            preflight(&plan, peers, squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .map(|p| {
                    let kind = if p.error { "E" } else { "W" };
                    format!("{kind} {}: {}", p.step.unwrap_or_default(), p.message)
                })
                .collect::<Vec<_>>()
        };
        let copilot = || vec![Provider::Copilot];
        let plan = "fix #any:proofkin Fix the parser";
        let none = SquadStore::default();
        let sharing = [
            any_peer("alice", copilot(), &["data"]),
            any_peer("bob", copilot(), &["data", "proofkin"]),
        ];
        assert!(
            check(&sharing, &none, plan).is_empty(),
            "{:?}",
            check(&sharing, &none, plan)
        );
        let elsewhere = [any_peer("alice", copilot(), &["data"])];
        assert_eq!(
            check(&elsewhere, &none, plan),
            [
                "E fix: no peer can run it: alice shares no folder 'proofkin' with you (it shares: data)"
            ]
        );
        assert_eq!(
            check(&[], &none, plan),
            ["E fix: no peer can run it: none on your allowlist is connected"]
        );
        // Sign-offs still go to a person.
        let err = Plan::parse("a approve #any ok?").unwrap_err().to_string();
        assert!(err.contains("needs a person: @name or @me"), "{err}");
        // A squad saved as `any` before it was built in still checks out, with a warning.
        let mut legacy = SquadStore::default();
        legacy.squads.push(Squad {
            name: "any".into(),
            members: vec!["bob".into()],
        });
        assert_eq!(
            check(&sharing, &legacy, plan),
            [
                "W fix: #any is your own squad any, saved before #any was built in: it hides the built-in #any (every peer on your allowlist); remove it (proofkin squad remove any) to use that one"
            ]
        );
    }

    /// The plan check warns (a plan may mean it) when a step checks the work of the step it
    /// applies on the peer that made it: both name the same peer, or only one member of its
    /// squad (`#any` too) can run it and that member can make the work. Not when another
    /// member can run it, or the one that can't make the work.
    #[test]
    fn the_plan_check_warns_when_a_step_checks_its_own_work() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let mut squads = SquadStore::default();
        squads.set("dev", vec!["w1".into(), "w2".into()]).unwrap();
        let warned_plan = |peers: &[PeerInfo], plan: &Plan| {
            preflight(plan, peers, &squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .filter(|p| p.message.contains("checks the work of"))
                .map(|p| {
                    let kind = if p.error { "E" } else { "W" };
                    format!("{kind} {}: {}", p.step.unwrap_or_default(), p.message)
                })
                .collect::<Vec<_>>()
        };
        let warned =
            |peers: &[PeerInfo], text: &str| warned_plan(peers, &Plan::parse(text).unwrap());
        let mut peers = worktree_peers(&["w1", "w2"]);
        let mut chain = Plan::parse(
            "tracker: acme/app\n\
             impl @w1:app issue=#10 make it\n\
             review after impl @w1:app apply=impl issue=#11 build on it",
        )
        .unwrap();
        assert!(warned_plan(&peers, &chain).is_empty());
        let same_peer = [
            "W review: step review checks the work of impl on the same peer (w1): name another peer, or use a squad",
        ];
        chain.steps[1].issue = None;
        assert_eq!(warned_plan(&peers, &chain), same_peer);
        // Parsing rejects duplicate issues, so set the same issue after parsing.
        chain.steps[1].issue = Some(NamedIssue::parse("ACME/APP#10").unwrap());
        assert_eq!(warned_plan(&peers, &chain), same_peer);
        chain.steps[0].issue = None;
        assert!(warned_plan(&peers, &chain).is_empty());

        let other = "impl @w1:app make it\nreview after impl @w2:app apply=impl check it";
        assert_eq!(warned(&peers, other), Vec::<String>::new());
        let squad = "impl #dev:app make it\nreview after impl #dev:app apply=impl check it";
        assert_eq!(
            warned(&peers, squad),
            Vec::<String>::new(),
            "w1 and w2 can both run it"
        );
        // w2 doesn't share app with worktrees: only w1 can run the review.
        peers[1].shares[0].worktrees = false;
        assert_eq!(
            warned(&peers, squad),
            [
                "W review: step review checks the work of impl on the same peer (w1): only w1 in #dev can run it"
            ]
        );
        chain.steps[1].target = Target::Squad("dev".into());
        assert!(warned_plan(&peers, &chain).is_empty());

        let any = "impl #any:app make it\nreview after impl #any:app apply=impl check it";
        assert_eq!(
            warned(&peers, any),
            [
                "W review: step review checks the work of impl on the same peer (w1): only w1 in #any can run it"
            ]
        );
        let elsewhere = "impl @w2:app make it\nreview after impl #dev:app apply=impl check it";
        assert_eq!(
            warned(&peers, elsewhere),
            Vec::<String>::new(),
            "w1 can't have made the work"
        );
    }

    /// The plan check warns on a step whose `verify=` names a Cargo check that will fail on
    /// every peer that can run it, with what each reports and where the fix is; not when a
    /// member can pass it, the step's checks aren't the failing ones, or it checks nothing.
    #[test]
    fn the_plan_check_warns_when_a_steps_cargo_checks_will_fail_wherever_it_can_run() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let squads = SquadStore::default();
        let warned = |peers: &[PeerInfo], text: &str| {
            let plan = Plan::parse(text).unwrap();
            preflight(&plan, peers, &squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .filter(|p| p.message.contains("will fail"))
                .map(|p| {
                    let kind = if p.error { "E" } else { "W" };
                    format!("{kind} {}: {}", p.step.unwrap_or_default(), p.message)
                })
                .collect::<Vec<_>>()
        };
        let mut peers = checked_peers(&["w1", "w2"]);
        peers[0].shares[0].toolchain = Some(rust_toolchain(Some(false), &[], &["lint", "test"]));
        assert_eq!(
            warned(&peers, "work @w1:app verify=test check it"),
            [
                "W work: verify=test will fail on w1's 'app': Rust 1.93.1, needs 1.94: its lint \
                 and test checks will fail; on its machine, proofkin doctor --profile \
                 <its profile> names the fix"
            ]
        );
        let any = "work #any:app verify=test check it";
        assert!(warned(&peers, any).is_empty(), "w2 can pass it");
        assert!(warned(&peers, "work @w1:app check it").is_empty());
        assert!(warned(&peers, "work @w1:web verify=test check it").is_empty());

        peers[1].shares[0].toolchain = Some(rust_toolchain(None, &["clippy"], &["lint"]));
        assert!(warned(&peers, any).is_empty(), "w2's test passes");
        assert_eq!(
            warned(&peers, "work #any:app verify=lint check it"),
            [
                "W work: verify=lint will fail on every peer that can run it: w1's 'app': Rust \
                 1.93.1, needs 1.94: its lint and test checks will fail; w2's 'app': Rust 1.93.1 \
                 without clippy: its lint check will fail; on their machines, proofkin doctor \
                 --profile <its profile> names the fix"
            ]
        );
    }

    /// Issue #1943: the plan check takes `pin=strict` on a step pinned to a peer: it finds
    /// nothing in it that it wouldn't find without it, and doesn't take it for task text.
    #[test]
    fn the_plan_check_accepts_pin_strict_on_a_step_pinned_to_a_peer() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let squads = SquadStore::default();
        let peers = checked_peers(&["w1", "w2"]);
        let found = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            assert_eq!(plan.steps[0].pin.strict, text.contains("pin=strict"));
            preflight(&plan, &peers, &squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .map(|p| format!("{} {}", p.error, p.message))
                .collect::<Vec<_>>()
        };
        let strict = found("work @w1:app pin=strict check it");
        assert_eq!(strict, found("work @w1:app check it"));
        assert!(!strict.iter().any(|m| m.contains("pin=")), "{strict:?}");
    }

    /// Issue #1943: a plan with a step pinned to a peer on the allowlist that isn't connected
    /// (asleep, say) can start: the step waits its grace for the peer, then follows its squad,
    /// and the plan check says so as a warning. With `pin=strict` it can't run without its
    /// peer, nor can a step pinned to a name not on the allowlist: both stay errors.
    #[test]
    fn the_plan_check_lets_a_step_pinned_to_an_absent_peer_start_unless_strict() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let squads = SquadStore::default();
        let peers = checked_peers(&["w1", "w2"]);
        let asleep = checked_peers(&["w3"]).remove(0);
        let mut trust = TrustStore::default();
        trust.allow(crate::trust::TrustedPeer {
            name: asleep.name.clone(),
            id: asleep.id,
            addrs: Default::default(),
            can_delegate: false,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 5,
            access: Access::Full,
            shares: vec!["app".into()],
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        });
        let recipients = Recipients::new(trust, Vec::new());
        let found = |text: &str| {
            preflight(
                &Plan::parse(text).unwrap(),
                &peers,
                &squads,
                &kb,
                &skills,
                &recipients,
            )
            .into_iter()
            .filter(|p| p.message.contains("is not connected"))
            .map(|p| (p.error, p.message))
            .collect::<Vec<_>>()
        };
        assert_eq!(
            found("work @w3:app check it"),
            [(
                false,
                "w3 is not connected: the step waits for it, and moves to a squad that can run \
                 it if w3 stays away for 10 minutes"
                    .to_owned()
            )]
        );
        assert_eq!(
            found("work @w3:app move-after=1 check it")[0].1,
            "w3 is not connected: the step waits for it, and moves to a squad that can run it \
             if w3 stays away for 1 minute"
        );
        let refused = [(true, "w3 is not connected".to_owned())];
        assert_eq!(found("work @w3:app pin=strict check it"), refused);
        assert_eq!(
            found("work @w9:app check it"),
            [(true, "w9 is not connected".to_owned())],
            "a name not on the allowlist"
        );
    }

    /// What the plan check finds in plan `text`, as `E step: message` for an error and `W` for a
    /// warning, while w1, on the allowlist, isn't connected (asleep, say). w2 and w3, in
    /// #devboxes with w1 and in #pair without it, open pull requests in folder app; w4, alone
    /// in #qa, doesn't.
    fn checked_while_w1_is_away(text: &str) -> Vec<String> {
        checked_with_w1(text, None)
    }

    /// As [`checked_while_w1_is_away`], but with w1 connected as `w1` says, if it is `Some`.
    fn checked_with_w1(text: &str, w1: Option<PeerInfo>) -> Vec<String> {
        checked_for_w1(text, w1, When::Now, |_, _| {})
    }

    /// As [`checked_while_w1_is_away`], for saving a schedule, with what `told` keeps in the
    /// allowlist of w1.
    fn scheduled_while_w1_is_away(
        text: &str,
        told: impl FnOnce(&mut TrustStore, &EndpointId),
    ) -> Vec<String> {
        checked_for_w1(text, None, When::Scheduled, told)
    }

    fn checked_for_w1(
        text: &str,
        w1: Option<PeerInfo>,
        when: When,
        told: impl FnOnce(&mut TrustStore, &EndpointId),
    ) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let mut squads = SquadStore::default();
        let devboxes = ["w1", "w2", "w3"].map(String::from).to_vec();
        squads.set("devboxes", devboxes).unwrap();
        squads.set("pair", vec!["w2".into(), "w3".into()]).unwrap();
        squads.set("qa", vec!["w4".into()]).unwrap();
        squads.set("solo", vec!["w1".into()]).unwrap();
        let asleep = vec!["w1".into(), "w5".into()];
        squads.set("asleep", asleep).unwrap();
        let hr = with_mark("Pay bands", &["HR".into()]);
        kb.write("hr", &hr, "").unwrap();
        let mut peers = checked_peers(&["w2", "w3", "w4"]);
        for peer in &mut peers[..2] {
            peer.shares[0].pull_requests = true;
        }
        let id = w1
            .as_ref()
            .map_or_else(|| iroh::SecretKey::generate().public(), |w1| w1.id);
        peers.extend(w1);
        let mut trust = TrustStore::default();
        trust.allow(crate::trust::TrustedPeer {
            name: "w1".into(),
            id,
            addrs: Default::default(),
            can_delegate: false,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 5,
            access: Access::Full,
            shares: vec!["app".into()],
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        });
        told(&mut trust, &id);
        let recipients = Recipients::new(trust, Vec::new());
        let plan = Plan::parse(text).unwrap();
        preflight_when(&plan, &peers, &squads, &kb, &skills, &recipients, when)
            .into_iter()
            .map(|p| {
                let kind = if p.error { "E" } else { "W" };
                format!("{kind} {}: {}", p.step.unwrap_or_default(), p.message)
            })
            .collect()
    }

    /// Step review of a resumed run, done on w1, its work committed to a branch or not.
    fn reviewed_on_w1(committed: bool) -> BTreeMap<String, StepState> {
        use crate::evidence::{Evidence, EvidenceKind, GitCommit};
        let key = iroh::SecretKey::generate().public();
        let mut evidence = Evidence::new(EvidenceKind::Task, "w1", key, key, 1);
        evidence.git = committed.then(|| GitCommit {
            branch: "p2p/boss/1-1".into(),
            base: "base".into(),
            commit: Some("c1".into()),
            files: Vec::new(),
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        let state = StepState::Done {
            peer: "w1".into(),
            output: "reviewed".into(),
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
        BTreeMap::from([("review".to_owned(), state)])
    }

    /// Issue #4013: members that can make the branch of a resumed pull request step but may not
    /// have its work (here it is for the owner's own peers on managed machines) don't stop the
    /// resume while the member holding the branch is away: the step waits for that member,
    /// unless it may not have the work either.
    #[test]
    fn a_resumed_pull_request_step_waits_for_its_branchs_member_when_the_others_may_not_have_it() {
        let text = "look @w1 pin=own Look at it\n\
                    review after look @w1:app Review it\n\
                    ship after review pr #devboxes:app";
        let made = reviewed_on_w1(true);
        let ship = |own: bool, management: Management| -> Vec<String> {
            let when = When::Resumed { finished: &made };
            checked_for_w1(text, None, when, |trust, id| {
                trust.peers[0].own = own;
                told_machine(trust, id, management);
            })
            .into_iter()
            .filter(|problem| problem[2..].starts_with("ship: "))
            .collect()
        };
        assert_eq!(
            ship(true, Management::Managed),
            ["W ship: waiting for w1 to reconnect: it holds the branch from step review"]
        );
        for (own, management) in [(false, Management::Managed), (true, Management::Personal)] {
            let found = ship(own, management);
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(
                found[0].starts_with("E ship: no online member of #devboxes that can run it"),
                "{found:?}"
            );
        }
    }

    /// Issue #4013: a resumed pull request step pinned to the offline member holding its branch,
    /// or on a squad with no member online, waits for that member only if it may have the step
    /// once it is back. Another offline member that may (w5) doesn't make up for it.
    #[test]
    fn a_resumed_pull_request_step_is_refused_if_its_branchs_member_may_not_have_it() {
        let made = reviewed_on_w1(true);
        let ship = |target: &str, own: bool, management: Management| -> Vec<String> {
            let text = format!(
                "look @w1 pin=own Look at it\n\
                 review after look @w1:app pin=strict Review it\n\
                 ship after review pr {target}:app"
            );
            let when = When::Resumed { finished: &made };
            checked_for_w1(&text, None, when, |trust, id| {
                trust.peers[0].own = own;
                told_machine(trust, id, management);
                let mut w5 = trust.peers[0].clone();
                w5.name = "w5".into();
                w5.id = iroh::SecretKey::generate().public();
                w5.own = true;
                let id = w5.id;
                trust.allow(w5);
                told_machine(trust, &id, Management::Managed);
            })
            .into_iter()
            .filter(|problem| problem[2..].starts_with("ship: "))
            .collect()
        };
        for target in ["@w1", "#asleep"] {
            assert_eq!(
                ship(target, true, Management::Managed),
                ["W ship: waiting for w1 to reconnect: it holds the branch from step review"],
                "{target}"
            );
            for (own, management) in [(false, Management::Managed), (true, Management::Personal)] {
                let found = ship(target, own, management);
                assert_eq!(found.len(), 1, "{target}: {found:?}");
                assert!(
                    found[0].starts_with("E ship: w1 is "),
                    "{target}: {found:?}"
                );
            }
        }
    }

    /// Issue #4013: while a resumed pull request step waits for the member holding its branch,
    /// only that member's grant counts for the Microsoft 365 content it gets from the step
    /// before: the resume is refused if that member has none for it, not if only members that
    /// can't make the branch have none.
    #[test]
    fn a_resumed_pull_request_step_waits_by_the_grant_of_its_branchs_member_alone() {
        let made = reviewed_on_w1(true);
        let ship = |target: &str, label: &str| -> Vec<String> {
            let text = format!(
                "review @w1:app pin=strict context=hr Review it\n\
                 ship after review pr {target}:app"
            );
            let when = When::Resumed { finished: &made };
            checked_for_w1(&text, None, when, |trust, id| {
                let mut w5 = trust.peers[0].clone();
                w5.name = "w5".into();
                w5.id = iroh::SecretKey::generate().public();
                trust.allow(w5);
                let w1 = trust.peers.iter_mut().find(|peer| peer.id == *id).unwrap();
                w1.m365 = Some(crate::trust::M365Grant {
                    labels: vec![label.to_owned()],
                    tools: false,
                });
                told_machine(trust, id, Management::Managed);
            })
            .into_iter()
            .filter(|problem| problem.contains("ship: ") || problem.contains("may not receive"))
            .collect()
        };
        for target in ["#devboxes", "#asleep", "@w1"] {
            assert_eq!(
                ship(target, "HR"),
                ["W ship: waiting for w1 to reconnect: it holds the branch from step review"],
                "{target}"
            );
            let found = ship(target, "General");
            assert!(
                found
                    .iter()
                    .any(|problem| problem.starts_with("E ") && problem.contains("may not receive")),
                "{target}: {found:?}"
            );
            assert!(!found.iter().any(|p| p.starts_with("W ")), "{found:?}");
        }
    }

    /// Issue #4013: a resumed pull request step whose branch the offline w1 made waits for w1,
    /// its note naming it and the step that made the branch, whether no online member can make
    /// that branch, no member is online or the step is pinned to w1. It is still refused if w1 isn't on the allowlist or in
    /// its squad, if w1 committed no branch, or in a plan that reuses no step.
    #[test]
    fn a_resumed_pull_request_step_waits_for_the_offline_member_holding_its_branch() {
        let done = reviewed_on_w1;
        let ship = |target: &str, when: When, allowed: bool| -> Vec<String> {
            let text =
                format!("review @w1:app pin=strict Review it\nship after review pr {target}:app");
            checked_for_w1(&text, None, when, |trust, _| {
                if !allowed {
                    trust.peers.clear();
                }
            })
            .into_iter()
            .filter(|problem| problem[2..].starts_with("ship: "))
            .collect()
        };
        let resumed = |finished| When::Resumed { finished };
        let made = done(true);
        let waits = ["W ship: waiting for w1 to reconnect: it holds the branch from step review"];
        assert_eq!(ship("#devboxes", resumed(&made), true), waits);
        assert_eq!(ship("#solo", resumed(&made), true), waits);
        assert_eq!(ship("@w1", resumed(&made), true), waits);

        let refused = [
            "E ship: w2 can't make the branch in step review; w3 can't make the branch in step \
             review",
        ];
        assert_eq!(ship("#devboxes", resumed(&made), false), refused);
        assert_eq!(ship("#pair", resumed(&made), true), refused);
        let uncommitted = done(false);
        assert_eq!(ship("#devboxes", resumed(&uncommitted), true), refused);
        assert_eq!(ship("#devboxes", When::Now, true), refused);
        let offline = ["E ship: no member of #solo is online"];
        assert_eq!(ship("#solo", When::Now, true), offline);
    }

    /// A schedule can wait for the offline peer that makes its pull request's branch, unless
    /// that peer couldn't open the pull request once it is back either.
    #[test]
    fn a_schedule_waits_for_the_offline_peer_that_makes_its_pull_requests_branch() {
        let plan = |squad: &str| {
            format!(
                "review @w1:app pin=strict expect=*fine* Review it\n\
                 ship after review pr #{squad}:app"
            )
        };
        let waits = |step: &str| {
            format!("W {step}: w1 isn't connected now: each run waits up to an hour for it.")
        };
        assert_eq!(
            scheduled_while_w1_is_away(&plan("devboxes"), |_, _| {}),
            [waits("review"), waits("ship")]
        );
        assert_eq!(
            scheduled_while_w1_is_away(&plan("pair"), |_, _| {}),
            [
                waits("review"),
                "E ship: w2 can't make the branch in step review; w3 can't make the branch in \
                 step review"
                    .to_owned()
            ]
        );
    }

    /// Issue #4569: a plan on a schedule without claims and `expect=` is warned that nothing in
    /// it can tell whether a run did its work. One with either isn't, nor one that isn't
    /// scheduled, nor one no model runs a step of, which can't have an `expect=`.
    #[test]
    fn only_a_schedule_with_no_claim_and_no_expect_is_warned_that_nothing_judges_its_runs() {
        let warning = "W : nothing in this plan can tell a run that did its work from one that \
                       didn't: add expect= to its step";
        let warned = |text: &str, when: When| {
            let found = checked_for_w1(text, None, when, |_, _| {});
            assert!(!found.iter().any(|p| p.starts_with("E ")), "{found:?}");
            let warnings = found.iter().filter(|p| p.contains("nothing in this plan"));
            warnings.cloned().collect::<Vec<_>>()
        };
        let bare = "sync #pair:app Sync the calendars";
        let two = format!("{bare}\nreport after sync #pair:app Say what changed");
        assert_eq!(warned(bare, When::Scheduled), [warning]);
        assert_eq!(warned(&two, When::Scheduled), [warning], "once a plan");
        assert!(warned(bare, When::Now).is_empty(), "not scheduled");
        for text in [
            "claim: C-1 They are synced\nsync #pair:app claims=C-1 Sync the calendars",
            "sync #pair:app expect=*synced* Sync the calendars",
            &format!("{bare}\nreport after sync #pair:app expect=*reported* Say what changed"),
            "ok approve @me Go on?",
        ] {
            assert!(warned(text, When::Scheduled).is_empty(), "{text}");
        }
    }

    /// Issue #4569: an `expect=` without `*` is said to match only the whole answer, on its
    /// step and in any plan. One with `*` isn't.
    #[test]
    fn an_expect_without_a_star_is_said_to_match_the_whole_answer_only() {
        let whole = "W sync: expect=synced must match the whole answer, not a word in it: a word \
                     anywhere in the answer is expect=*word*";
        for when in [When::Now, When::Scheduled] {
            let found = |pattern: &str| {
                let text = format!("sync #pair:app expect={pattern} Sync the calendars");
                checked_for_w1(&text, None, when, |_, _| {})
            };
            assert_eq!(found("synced"), [whole]);
            for pattern in ["*synced*", "synced*", "*"] {
                assert!(found(pattern).is_empty(), "{pattern}: {:?}", found(pattern));
            }
        }
    }

    /// What the allowlist says an offline peer may not have refuses a schedule: that peer
    /// connecting wouldn't help.
    #[test]
    fn a_schedule_refuses_content_its_offline_peer_or_squad_may_not_receive() {
        let told = |label: &'static str, management: Management| {
            move |trust: &mut TrustStore, id: &EndpointId| {
                trust.peers[0].m365 = Some(crate::trust::M365Grant {
                    labels: vec![label.to_owned()],
                    tools: false,
                });
                told_machine(trust, id, management);
            }
        };
        let errors = |found: &[String]| -> Vec<String> {
            let errors = found.iter().filter(|p| p.starts_with("E "));
            errors.cloned().collect()
        };
        for step in ["a @w1:app pin=strict", "a #solo:app"] {
            let plan = format!("{step} context=hr Do it");
            let found = scheduled_while_w1_is_away(&plan, told("HR", Management::Managed));
            assert!(errors(&found).is_empty(), "{found:?}");
            assert!(
                found[0].contains("each run waits up to an hour"),
                "{found:?}"
            );

            let found = scheduled_while_w1_is_away(&plan, told("General", Management::Managed));
            assert_eq!(errors(&found).len(), 1, "{found:?}");
            assert!(errors(&found)[0].contains("may not receive"), "{found:?}");

            let found = scheduled_while_w1_is_away(&plan, told("HR", Management::Personal));
            assert!(
                errors(&found)
                    .iter()
                    .any(|p| p.contains("w1 is a personal machine")),
                "{found:?}"
            );
        }
    }

    /// Issue #2063: a pull request step on #devboxes whose branch is made by a step pinned to
    /// w1 with `or #devboxes` passes the check while w1 is away: that step goes to #devboxes,
    /// whose members w2 and w3 can make the branch and open the pull request. The check only
    /// warns that it goes there.
    #[test]
    fn the_check_passes_a_pull_request_while_its_branch_steps_peer_is_away_with_or_squad() {
        assert_eq!(
            checked_while_w1_is_away(
                "review @w1:app or #devboxes Review it\nship after review pr #devboxes:app"
            ),
            ["W review: w1 is not connected: it goes to #devboxes instead"]
        );
    }

    /// Issue #2063: without `or #squad`, the step making the branch follows its folder's squad
    /// while w1 stays away (#1943): #devboxes, which its pull request step runs on. The check
    /// counts that squad's members as able to make the branch, and only warns that the step
    /// waits for w1. Where most of the plan's steps in the folder run on #qa, the step would
    /// move there instead, and #devboxes' members can't make the branch: the check refuses it.
    #[test]
    fn the_check_passes_a_pull_request_while_its_branch_steps_peer_is_away_and_it_follows_its_squad()
     {
        let plan = "review @w1:app Review it\nship after review pr #devboxes:app";
        let waits = "W review: w1 is not connected: the step waits for it, and moves to a squad \
                     that can run it if w1 stays away for 10 minutes";
        assert_eq!(checked_while_w1_is_away(plan), [waits]);
        let on_qa = format!("{plan}\nlint #qa:app Lint it\ntest #qa:app Test it");
        assert_eq!(
            checked_while_w1_is_away(&on_qa),
            [
                waits,
                "E ship: w2 can't make the branch in step review; w3 can't make the branch in \
                 step review"
            ]
        );
    }

    /// Issue #2063: a step making the branch with `pin=strict` never leaves w1, so while w1 is
    /// away the check still refuses the plan, naming w1, and no member of #devboxes can make
    /// the branch of its pull request step.
    #[test]
    fn the_check_refuses_a_pull_request_while_its_branch_steps_peer_is_away_with_pin_strict() {
        assert_eq!(
            checked_while_w1_is_away(
                "review @w1:app pin=strict Review it\nship after review pr #devboxes:app"
            ),
            [
                "E review: w1 is not connected",
                "E ship: w2 can't make the branch in step review; w3 can't make the branch in \
                 step review"
            ]
        );
    }

    /// Issue #2063: while w1 is connected, the step making the branch runs there, whether it has
    /// `or #squad` or follows its squad. So the check still refuses it, naming w1, when w1
    /// can't open the pull request, outside #pair or with pull requests off in folder app, even
    /// though the squad the step would go to has members that can; and passes it when w1 can.
    #[test]
    fn the_check_refuses_a_branch_step_whose_connected_peer_cant_open_its_pull_request() {
        let w1 = |pull_requests: bool| {
            let mut w1 = checked_peers(&["w1"]).remove(0);
            w1.shares[0].pull_requests = pull_requests;
            Some(w1)
        };
        let plan = |squad: &str, fallback: &str| {
            format!("review @w1:app{fallback} Review it\nship after review pr #{squad}:app")
        };
        for plan in [plan("pair", " or #pair"), plan("pair", "")] {
            assert_eq!(
                checked_with_w1(&plan, w1(true)),
                ["E review: w1 isn't in #pair for pull request step ship"],
                "{plan}"
            );
        }
        for plan in [plan("devboxes", " or #devboxes"), plan("devboxes", "")] {
            assert_eq!(
                checked_with_w1(&plan, w1(false)),
                [
                    "E review: for pull request step ship (folder 'app' on w1 doesn't take pull \
                     request steps (its owner allows them with: proofkin share pull-requests \
                     app), or its agent is older)"
                ],
                "{plan}"
            );
            let checked = checked_with_w1(&plan, w1(true));
            assert!(checked.is_empty(), "{plan}: {checked:?}");
        }
    }

    /// The plan check warns on a step whose `verify=` names a check that needs a tool missing
    /// or too old on every peer that can run it, with what each reports (#1154); not when a
    /// member can pass it or the step's checks don't need the tool.
    #[test]
    fn the_plan_check_warns_when_a_steps_checks_need_a_tool_missing_wherever_it_can_run() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let squads = SquadStore::default();
        let warned = |peers: &[PeerInfo], text: &str| {
            let plan = Plan::parse(text).unwrap();
            preflight(&plan, peers, &squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .filter(|p| p.message.contains("will fail"))
                .map(|p| {
                    let kind = if p.error { "E" } else { "W" };
                    format!("{kind} {}: {}", p.step.unwrap_or_default(), p.message)
                })
                .collect::<Vec<_>>()
        };
        let mut peers = checked_peers(&["w1", "w2"]);
        peers[0].shares[0].tools = vec![missing_pnpm()];
        assert_eq!(
            warned(&peers, "work @w1:app verify=test check it"),
            [
                "W work: verify=test will fail on w1's 'app': pnpm isn't installed: its test \
                 check will fail; on its machine, proofkin doctor --profile <its profile> names \
                 the fix"
            ]
        );
        let any = "work #any:app verify=test check it";
        assert!(warned(&peers, any).is_empty(), "w2 can pass it");
        assert!(warned(&peers, "work @w1:app verify=lint check it").is_empty());

        peers[1].shares[0].tools = vec![crate::protocol::ShareTool {
            tool: "Node".into(),
            version: Some("18.17.0".into()),
            needs: Some("engines.node >=20".into()),
            fix: Some("install Node 20 or later (nvm install 20, or https://nodejs.org)".into()),
            failing: vec!["lint".into(), "test".into()],
        }];
        assert_eq!(
            warned(&peers, any),
            [
                "W work: verify=test will fail on every peer that can run it: w1's 'app': pnpm \
                 isn't installed: its test check will fail; w2's 'app': Node 18.17.0, needs \
                 engines.node >=20: its lint and test checks will fail; on their machines, \
                 proofkin doctor --profile <its profile> names the fix"
            ]
        );
    }

    /// What the plan check says of check e2e in plan `text`, as `E step: message` for an error
    /// and `W` for a warning, with squad #dev of w1 and w2.
    fn said_of_e2e(peers: &[PeerInfo], recipients: &Recipients, text: &str) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let mut squads = SquadStore::default();
        squads.set("dev", vec!["w1".into(), "w2".into()]).unwrap();
        let plan = Plan::parse(text).unwrap();
        preflight(&plan, peers, &squads, &kb, &skills, recipients)
            .into_iter()
            .filter(|p| p.message.contains("check e2e"))
            .map(|p| {
                let kind = if p.error { "E" } else { "W" };
                format!("{kind} {}: {}", p.step.unwrap_or_default(), p.message)
            })
            .collect()
    }

    /// Peers `names` as this repository's workers are today: folders "app" and "web" with
    /// checks claims, clippy, fmt and test, full access and no check e2e.
    fn peers_without_e2e(names: &[&str]) -> Vec<PeerInfo> {
        let mut peers = checked_peers(names);
        for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
            share.checks = ["claims", "clippy", "fmt", "test"]
                .map(String::from)
                .to_vec();
        }
        peers
    }

    fn no_e2e(file: &str, folder: &str, members: &str) -> String {
        format!(
            "W work: it changes {file}, but no worker it can go to can run check e2e in folder \
             '{folder}' ({members}), so none runs its browser tests. The step runs without them; \
             to have them run, the folder's owner gives it full access and the check (share add \
             --check e2e=COMMAND), then add e2e to the step's verify="
        )
    }

    /// Issue #5195: a step pinned to a worker as they are today is warned that none runs its
    /// browser tests when it changes a file of ui/ or e2e/, though another peer has the check;
    /// not once its own worker can run it, in the folder the step is in. A folder's check runs
    /// only with full access there.
    #[test]
    fn the_plan_check_warns_when_a_pinned_ui_steps_folder_has_no_e2e_check() {
        let mut peers = peers_without_e2e(&["w1", "w2"]);
        let said = |peers: &[PeerInfo], text: &str| said_of_e2e(peers, &Default::default(), text);
        peers[1].shares[0].checks.push("e2e".into());
        let app = "work @w1:app verify=clippy,test Change ui/app.css: a wider pane";
        assert_eq!(said(&peers, app), [no_e2e("ui/app.css", "app", "w1")]);
        assert_eq!(
            said(&peers, "work @w1:app Fix e2e/tests/page-scroll.spec.mjs"),
            [no_e2e("e2e/tests/page-scroll.spec.mjs", "app", "w1")]
        );
        // A folder or a pattern counts, as it does for a plan's draft.
        for (text, folder) in [
            ("work @w1:app Change the scripts in `ui/app/`.", "ui/app/"),
            ("work @w1:app Change ui/app/*.js", "ui/app/"),
            ("work @w1:app Fix the specs in e2e/**", "e2e/"),
        ] {
            assert_eq!(said(&peers, text), [no_e2e(folder, "app", "w1")], "{text}");
        }

        // Its other folder's check is no help in this one.
        peers[0].shares[1].checks.push("e2e".into());
        assert_eq!(said(&peers, app), [no_e2e("ui/app.css", "app", "w1")]);
        let web = "work @w1:web Change ui/app.css: a wider pane";
        assert!(said(&peers, web).is_empty());
        peers[0].shares[1].access = Access::WorkspaceWrite;
        assert_eq!(said(&peers, web), [no_e2e("ui/app.css", "web", "w1")]);
    }

    /// Issue #5195: a squad step that changes ui/ is warned only when no member that may take it
    /// can run the check: one that can is enough, but not a peer outside the squad, a member
    /// that doesn't serve the step's provider or model, nor one on a personal machine for a work
    /// repository.
    #[test]
    fn the_plan_check_warns_of_a_squads_ui_step_only_when_no_eligible_member_has_the_e2e_check() {
        let none = Recipients::default();
        let step = "work #dev:app Change ui/app.css: a wider pane";
        let mut peers = peers_without_e2e(&["w1", "w2", "w3"]);
        peers[2].shares[0].checks.push("e2e".into());
        let neither = [no_e2e("ui/app.css", "app", "w1 and w2")];
        assert_eq!(said_of_e2e(&peers, &none, step), neither);
        let any = "work #any:app Change ui/app.css: a wider pane";
        assert!(said_of_e2e(&peers, &none, any).is_empty(), "w3 has it");

        peers[1].shares[0].checks.push("e2e".into());
        assert!(said_of_e2e(&peers, &none, step).is_empty(), "w2 has it");

        let only_w1 = [no_e2e("ui/app.css", "app", "w1")];
        let mut other = peers.clone();
        other[1].capabilities = vec![Provider::Claude];
        assert_eq!(said_of_e2e(&other, &none, step), only_w1);
        let mut other = peers.clone();
        other[1].models.insert(
            Provider::Copilot,
            crate::models::ModelChoice {
                allowed: vec!["gpt-5".into()],
                ..Default::default()
            },
        );
        let model = "work #dev:app model=claude-opus-5.5 Change ui/app.css: a wider pane";
        assert_eq!(said_of_e2e(&other, &none, model), only_w1);

        let mut trust = TrustStore::default();
        for (peer, management) in peers
            .iter_mut()
            .zip([Management::Managed, Management::Personal])
        {
            peer.shares[0].repo = Some("contoso.ghe.com/acme/app".into());
            let entry = serde_json::json!({ "name": peer.name, "id": peer.id });
            trust.peers.push(serde_json::from_value(entry).unwrap());
            told_machine(&mut trust, &peer.id, management);
        }
        let work = Recipients::new(trust, Vec::new());
        assert_eq!(said_of_e2e(&peers, &work, step), only_w1);
    }

    /// Issue #5195: a squad's placement skips a member whose model list is empty or lacks its
    /// default model, for a step that names no model, and one without a shell for it: its check
    /// is no help then. A step pinned to it still goes there, and one whose whole squad is
    /// skipped waits for any of it.
    #[test]
    fn the_plan_check_doesnt_count_the_e2e_check_of_a_member_placement_skips() {
        let said = |peers: &[PeerInfo], text: &str| said_of_e2e(peers, &Default::default(), text);
        let step = "work #dev:app Change ui/app.css: a wider pane";
        let only_w1 = [no_e2e("ui/app.css", "app", "w1")];
        let mut peers = peers_without_e2e(&["w1", "w2"]);
        peers[1].shares[0].checks.push("e2e".into());
        assert!(said(&peers, step).is_empty(), "w2 can take it");

        let mut empty = peers.clone();
        empty[1].offers = copilot_lists(&[]);
        assert_eq!(said(&empty, step), only_w1);
        assert!(said(&empty, "work @w2:app Change ui/app.css").is_empty());
        empty[0].offers = copilot_lists(&[]);
        assert!(said(&empty, step).is_empty(), "it waits for either");
        empty[1].shares[0].checks.pop();
        let neither = [no_e2e("ui/app.css", "app", "w1 and w2")];
        assert_eq!(said(&empty, step), neither);

        let mut default = peers.clone();
        default[1].offers = copilot_lists(&["gpt-5.5"]);
        let choice = |model: &str| crate::models::ModelChoice {
            default: Some(model.into()),
            ..Default::default()
        };
        let models = &mut default[1].models;
        models.insert(Provider::Copilot, choice("claude-opus-5.5"));
        assert_eq!(said(&default, step), only_w1);
        let models = &mut default[1].models;
        models.insert(Provider::Copilot, choice("gpt-5.5"));
        assert!(said(&default, step).is_empty(), "its list has its default");

        let mut shell = peers.clone();
        shell[1].load = Some(crate::agent::PeerLoad {
            no_powershell: Some(crate::llm::policy::tools::NoPowershell::Missing),
            ..Default::default()
        });
        assert_eq!(said(&shell, step), only_w1);
    }

    /// Issue #5195: a pinned step with a fallback squad is judged by its own peer while that is
    /// connected, as it goes there, and by the squad's members once it isn't.
    #[test]
    fn the_plan_check_looks_for_the_e2e_check_in_the_fallback_squad_only_while_the_peer_is_away() {
        let said = |peers: &[PeerInfo]| {
            let text = "work @w1:app or #dev Change ui/app.css: a wider pane";
            said_of_e2e(peers, &Default::default(), text)
        };
        let mut peers = peers_without_e2e(&["w1", "w2"]);
        assert_eq!(said(&peers[1..]), [no_e2e("ui/app.css", "app", "w2")]);
        peers[1].shares[0].checks.push("e2e".into());
        assert!(said(&peers[1..]).is_empty(), "it goes to w2, which has it");
        assert_eq!(said(&peers), [no_e2e("ui/app.css", "app", "w1")]);
    }

    /// Issue #5195: only a step that changes ui/ or e2e/ is warned: not one that reads a file
    /// there, changes others or changes nothing. One that asks for the check itself gets the
    /// error of a check its folder doesn't have, and no warning.
    #[test]
    fn the_plan_check_warns_of_no_e2e_check_only_for_a_step_that_changes_the_ui() {
        let peers = peers_without_e2e(&["w1", "w2"]);
        let said = |text: &str| said_of_e2e(&peers, &Default::default(), text);
        for quiet in [
            "work @w1:app Change src/ui.rs: a new route. Read first: ui/app.css.",
            "work @w1:app Change src/ui.rs: a new route. Read first: ui/app/ and e2e/**.",
            "work @w1:app Change docs/web-ui.md as ui/app.css does",
            "work @w1:app Change src/ui.rs, but don't change ui/app.css",
            "work @w1:app Change crates/x/ui/app.css: a wider pane",
            "work @w1:app access=read Say how to change ui/app.css, then fix ui/app.css",
            "review @w1:app Review the work, change nothing. Then say how to fix ui/app.css",
        ] {
            assert!(said(quiet).is_empty(), "{quiet}: {:?}", said(quiet));
        }
        let asked = said("work @w1:app verify=test,e2e Change ui/app.css: a wider pane");
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(
            asked[0].starts_with("E work: folder 'app' on w1 has no check e2e (it has: claims,"),
            "{asked:?}"
        );
    }

    /// A step that names a skill only its folder's repository keeps (#1540) is warned of the
    /// peers that could run it from before repository skills: they would run it without the
    /// skill. A peer that reads them, or a skill the boss sends, gets no warning.
    #[test]
    fn the_plan_check_warns_when_a_peer_before_repository_skills_could_run_a_step_naming_one() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let clone = dir.path().join("clone");
        let in_repo = clone.join(crate::repository_skills::DIR);
        std::fs::create_dir_all(&in_repo).unwrap();
        std::fs::write(
            in_repo.join("house-style.md"),
            "---\nname: house-style\n---\nTabs.",
        )
        .unwrap();
        let repos = dir.path().join("repos.json");
        let linked = crate::github::Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: clone,
            branch: "main".into(),
        };
        crate::github::RepoStore {
            repos: vec![linked],
        }
        .save(&repos)
        .unwrap();
        let skills = Skills::new(dir.path().join("skills")).with_linked_repos(&repos);
        let mut peers = worktree_peers(&["old", "new"]);
        peers[0].version = Some("0.56.0".into());
        peers[1].version = Some("0.56.1".into());
        let mut squads = SquadStore::default();
        squads
            .set("pair", vec!["old".into(), "new".into()])
            .unwrap();
        let problems = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            preflight(&plan, &peers, &squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .map(|p| {
                    let kind = if p.error { "E" } else { "W" };
                    format!("{kind} {}: {}", p.step.unwrap_or_default(), p.message)
                })
                .collect::<Vec<_>>()
        };
        let old = "old (v0.56.0) would run it without skill 'house-style', which only its \
                   folder's repository keeps: peers before v0.56.1 don't read repository skills";
        assert_eq!(
            problems("a @old:app skill=house-style do"),
            [format!("W a: {old}")]
        );
        assert_eq!(
            problems("b #pair:app skill=house-style do"),
            [format!("W b: {old}")]
        );
        assert!(problems("c @new:app skill=house-style do").is_empty());
        assert!(problems("d @old:app skill=code-review do").is_empty());
    }

    /// Issue #1646: a pull request step that adds labels is warned of the peers that could
    /// open its pull request from before labels: they would open it without them. One that
    /// adds them, or a step without labels, gets no such warning.
    #[test]
    fn the_plan_check_warns_when_a_peer_before_labels_could_open_a_labeled_pull_request() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let since = crate::pulls::LABELS_SINCE;
        let mut peers = worktree_peers(&["old", "new"]);
        peers[0].version = Some("0.56.5".into());
        peers[1].version = Some(since.into());
        for peer in &mut peers {
            peer.shares[0].pull_requests = true;
        }
        let mut squads = SquadStore::default();
        squads
            .set("pair", vec!["old".into(), "new".into()])
            .unwrap();
        let problems = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            preflight(&plan, &peers, &squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .map(|p| {
                    let kind = if p.error { "E" } else { "W" };
                    format!("{kind} {}: {}", p.step.unwrap_or_default(), p.message)
                })
                .collect::<Vec<_>>()
        };
        let old = format!(
            "W ship: old (v0.56.5) would open its pull request without the label windows: \
             peers before v{since} don't add labels"
        );
        assert_eq!(
            problems("a @old:app do\nship after a pr @old:app labels=windows"),
            std::slice::from_ref(&old)
        );
        assert_eq!(
            problems("a #pair:app do\nship after a pr #pair:app labels=windows"),
            [old]
        );
        assert!(problems("a @new:app do\nship after a pr @new:app labels=windows").is_empty());
        assert!(problems("a @old:app do\nship after a pr @old:app").is_empty());
    }

    /// Issue #1891: a pull request step of a run tracked in Azure Boards names, on its card, a
    /// peer from before pull requests link their run's work item: it would open its pull request
    /// without the link. A peer from that release on isn't named.
    #[test]
    fn a_pull_request_steps_card_names_a_peer_before_work_item_links() {
        let since = crate::pulls::WORK_ITEM_SINCE;
        let mut peers = worktree_peers(&["old", "new"]);
        peers[0].version = Some("0.56.10".into());
        peers[1].version = Some(since.into());
        assert_eq!(
            work_item_version_note(&peers[0]),
            Some(format!(
                "its pull request won't be linked to its Azure Boards work item: old runs \
                 v0.56.10 (v{since} links it)"
            ))
        );
        assert_eq!(work_item_version_note(&peers[1]), None);
    }

    /// Issue #2529: a pull request step of a plan that supersedes pull requests names, on its
    /// card, a peer from before pull requests name them: its description wouldn't.
    #[test]
    fn a_pull_request_steps_card_names_a_peer_before_superseded_pull_requests_are_named() {
        let since = crate::pulls::SUPERSEDES_SINCE;
        let mut peers = worktree_peers(&["old", "new"]);
        peers[0].version = Some("0.56.18".into());
        peers[1].version = Some(since.into());
        assert_eq!(
            supersedes_version_note(&peers[0]),
            Some(format!(
                "its pull request won't name the pull requests the plan supersedes: old runs \
                 v0.56.18 (v{since} names them)"
            ))
        );
        assert_eq!(supersedes_version_note(&peers[1]), None);
    }

    /// Issue #4643: a pull request step whose plan wrote the description names, on its card, a
    /// peer from before pull requests start with it. v0.56.45 ships without it, so its peers are
    /// older ones.
    #[test]
    fn a_pull_request_steps_card_names_a_peer_before_written_descriptions() {
        let since = crate::pulls::DESCRIPTION_SINCE;
        let mut peers = worktree_peers(&["old", "new"]);
        peers[0].version = Some("0.56.45".into());
        peers[1].version = Some(since.into());
        assert_eq!(
            description_version_note(&peers[0]),
            Some(format!(
                "its pull request won't have the description the plan wrote: old runs v0.56.45 \
                 (v{since} adds it)"
            ))
        );
        assert_eq!(description_version_note(&peers[1]), None);
    }

    /// Issue #2309: a fan-in goes only to a peer whose release merges the work of each step it
    /// applies onto the first one's: the plan check refuses an older one, which would start
    /// from the first one's work alone, and a squad leaves it out. A step that applies one
    /// step's work goes to it as before. v0.56.16 shipped without fan-ins, so its workers are
    /// older ones.
    #[test]
    fn a_fan_in_goes_only_to_peers_that_merge_the_work_of_each_step_it_applies() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let since = crate::llm::FAN_IN_SINCE;
        let mut peers = worktree_peers(&["old", "new"]);
        peers[0].version = Some("0.56.16".into());
        peers[1].version = Some(since.into());
        let mut squads = SquadStore::default();
        squads
            .set("pair", vec!["old".into(), "new".into()])
            .unwrap();
        let errors = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            preflight(&plan, &peers, &squads, &kb, &skills, &Recipients::default())
                .into_iter()
                .filter(|p| p.error)
                .map(|p| format!("{}: {}", p.step.unwrap_or_default(), p.message))
                .collect::<Vec<_>>()
        };
        let steps = "a @new:app do\nb @new:app do\n";
        assert_eq!(
            errors(&format!("{steps}join after a,b @old:app apply=a,b Join")),
            [format!(
                "join: old runs v0.56.16: it would start from the work of a alone (v{since} \
                 merges the work of each step it applies)"
            )]
        );
        assert!(errors(&format!("{steps}join after a,b @new:app apply=a,b Join")).is_empty());
        assert!(errors(&format!("{steps}join after a,b #pair:app apply=a,b Join")).is_empty());
        assert!(errors(&format!("{steps}check after a @old:app apply=a Check")).is_empty());
    }

    /// The plan check warns when more steps can run at once on one machine's agents (named,
    /// or a squad all on it) than its task budget: the one its agents report, or else the
    /// sum of their slots. Steps after others, and squads across machines, don't add up.
    #[test]
    fn the_plan_check_warns_when_more_steps_can_run_at_once_on_a_machine_than_its_budget() {
        let mut peers = checked_peers(&["w1", "w2", "w3"]);
        for peer in &mut peers[..2] {
            peer.machine = Some(machine_with("shared", (12, 16), (400, 500), 10));
        }
        peers[2].machine = Some(machine_with("other", (12, 16), (400, 500), 10));
        let mut squads = SquadStore::default();
        squads.set("pair", vec!["w1".into(), "w2".into()]).unwrap();
        let warnings = |peers: &[PeerInfo], text: &str| {
            machine_budget_warnings(&Plan::parse(text).unwrap(), peers, &squads)
                .into_iter()
                .map(|p| format!("{}: {}", p.step.unwrap_or_default(), p.message))
                .collect::<Vec<_>>()
        };
        let five = "a @w1:app do a\nb @w1:app do b\nc @w2:app do c\nd #pair:app do d\n\
                    e @w2:app do e\nf #any:app do f\ng @w3:app do g";
        assert_eq!(
            warnings(&peers, five),
            [
                "a: steps a, b, c, d, e can run at once on one machine (w1, w2), more than its task budget of 4: the others wait there for a free slot"
            ]
        );
        let later = "a @w1:app do a\nb @w1:app do b\nc @w2:app do c\nd #pair:app do d\n\
                     e after a @w2:app do e";
        assert!(warnings(&peers, later).is_empty());

        for peer in &mut peers[..2] {
            peer.machine.as_mut().unwrap().task_budget = Some(3);
        }
        assert!(warnings(&peers, "a @w1:app do a\nb @w2:app do b\nc #pair:app do c").is_empty());
        assert_eq!(
            warnings(
                &peers,
                "a @w1:app do a\nb @w2:app do b\nc #pair:app do c\nd @w1:app do d"
            ),
            [
                "a: steps a, b, c, d can run at once on one machine (w1, w2), more than its task budget of 3: the others wait there for a free slot"
            ]
        );
    }

    #[test]
    fn the_plan_check_needs_changes_on_for_a_step_that_makes_them() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let plan = Plan::parse(
            "draft @workiq Draft the replies\nok after draft approve @me Send them?\nsend after ok @workiq apply=draft",
        )
        .unwrap();
        let mut recipients = Recipients {
            profile: Some("boss".into()),
            workiq_account: true,
            ..Recipients::default()
        };
        let errors = |recipients: &Recipients| -> Vec<String> {
            preflight(&plan, &[], &SquadStore::default(), &kb, &skills, recipients)
                .into_iter()
                .filter(|p| p.error)
                .map(|p| p.message)
                .collect()
        };
        let found = errors(&recipients);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("it makes the Microsoft 365 changes step 'draft' proposes")
                && found[0].contains("proofkin workiq changes on --profile boss"),
            "{}",
            found[0]
        );
        recipients.workiq_changes = true;
        assert!(errors(&recipients).is_empty());
    }

    #[test]
    fn the_plan_check_needs_the_work_iq_account_for_workiq_steps() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let peer = PeerInfo {
            name: "plain".into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: vec![ShareInfo {
                name: crate::shares::DATA_SHARE.into(),
                access: Access::ReadOnly,
                repo: None,
                links_read: true,
                checks: Vec::new(),
                worktrees: false,
                cargo_lock: false,
                mcp: Vec::new(),
                mcp_about: Default::default(),
                team: false,
                pull_requests: false,
                pull_request_takeover: false,
                pull_request_approval: false,
                toolchain: None,
                tools: Vec::new(),
                ci_checks: Vec::new(),
                github_check: None,
                task_limit: None,
                tasks: None,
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
        };
        let mut trust = TrustStore::default();
        trust.allow(crate::trust::TrustedPeer {
            name: peer.name.clone(),
            id: peer.id,
            addrs: Default::default(),
            can_delegate: false,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 5,
            access: Access::ReadOnly,
            shares: vec![crate::shares::DATA_SHARE.into()],
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        });
        // On a managed machine: only its grant can keep Microsoft 365 content from it.
        told_machine(&mut trust, &peer.id, Management::Managed);
        let mut recipients = Recipients::new(trust, Vec::new());
        recipients.profile = Some("boss".into());
        let errors = |text: &str, recipients: &Recipients| -> Vec<String> {
            preflight(
                &Plan::parse(text).unwrap(),
                std::slice::from_ref(&peer),
                &SquadStore::default(),
                &kb,
                &skills,
                recipients,
            )
            .into_iter()
            .filter(|p| p.error)
            .map(|p| p.message)
            .collect()
        };

        let found = errors("a @workiq What changed?", &recipients);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("a @workiq step needs this profile's Work IQ sign-in")
                && found[0].contains("proofkin auth login workiq --profile boss"),
            "{}",
            found[0]
        );

        recipients.workiq_account = true;
        assert!(errors("a @workiq What changed?", &recipients).is_empty());

        // A peer with no Microsoft 365 grant can't take a step after it.
        let found = errors("a @workiq What changed?\nb after a @plain use", &recipients);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("step 'b'") && found[0].contains("no Microsoft 365 grant"),
            "{}",
            found[0]
        );
    }

    #[test]
    fn the_plan_check_needs_a_sign_in_and_a_recipient_for_workiq_steps() {
        use crate::trust::{M365Grant, TrustedPeer};
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let peer = |name: &str| PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: vec![ShareInfo {
                name: crate::shares::DATA_SHARE.into(),
                access: Access::ReadOnly,
                repo: None,
                links_read: true,
                checks: Vec::new(),
                worktrees: false,
                cargo_lock: false,
                mcp: Vec::new(),
                mcp_about: Default::default(),
                team: false,
                pull_requests: false,
                pull_request_takeover: false,
                pull_request_approval: false,
                toolchain: None,
                tools: Vec::new(),
                ci_checks: Vec::new(),
                github_check: None,
                task_limit: None,
                tasks: None,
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
        };
        let peers = vec![peer("open"), peer("plain"), peer("wide"), peer("helper")];
        let grants = [
            Some(vec!["General", "HR"]),
            None,
            Some(vec!["General"]),
            None,
        ];
        let mut trust = TrustStore::default();
        for (p, labels) in peers.iter().zip(grants) {
            trust.allow(TrustedPeer {
                name: p.name.clone(),
                id: p.id,
                addrs: Default::default(),
                can_delegate: false,
                can_upgrade: false,
                can_control: false,
                paused: false,
                tasks_per_hour: 5,
                access: Access::ReadOnly,
                shares: vec![crate::shares::DATA_SHARE.into()],
                m365: labels.map(|labels| M365Grant {
                    labels: labels.iter().map(|l| (*l).to_owned()).collect(),
                    tools: false,
                }),
                own: false,
                github: None,
                agents: Vec::new(),
            });
            // On managed machines: only their grants can keep Microsoft 365 content from them.
            told_machine(&mut trust, &p.id, Management::Managed);
        }
        let helper = peers[3].id;
        let mut recipients = Recipients::new(trust, vec![helper]);
        recipients.profile = Some("boss".into());
        let check = |text: &str, recipients: &Recipients| -> (Vec<String>, Vec<String>) {
            let problems = preflight(
                &Plan::parse(text).unwrap(),
                &peers,
                &SquadStore::default(),
                &kb,
                &skills,
                recipients,
            );
            let by = |error: bool| {
                problems
                    .iter()
                    .filter(|p| p.error == error)
                    .map(|p| {
                        [vec![p.message.clone()], p.details.clone()]
                            .concat()
                            .join("\n")
                    })
                    .collect()
            };
            (by(true), by(false))
        };

        let (errors, _) = check("a @helper workiq=all find", &recipients);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].contains("proofkin auth login workiq --profile boss"),
            "{}",
            errors[0]
        );

        recipients.workiq_account = true;
        assert!(check("a @helper workiq=all find", &recipients).0.is_empty());
        assert!(check("a @wide workiq=email find", &recipients).0.is_empty());
        let (errors, _) = check("a @plain workiq=email find", &recipients);
        assert_eq!(errors.len(), 1, "{errors:?}");
        for part in [
            "step 'a'",
            "plain may not receive",
            "no Microsoft 365 grant",
            &format!("proofkin peers allow {} --name plain", peers[1].id),
        ] {
            assert!(errors[0].contains(part), "{part}: {}", errors[0]);
        }

        // A peer gets what its grant allows: a step after that goes to a peer with a
        // narrower grant is an error now.
        let (errors, _) = check("a @open workiq=all find\nb after a @wide use", &recipients);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].contains("grant doesn't include HR"),
            "{}",
            errors[0]
        );

        // From an own worker the labels are only known when it runs: a warning, and the
        // step is checked when it is sent.
        let (errors, warnings) = check(
            "a @helper workiq=all find\nb after a @wide use",
            &recipients,
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("checked when the step is sent")),
            "{warnings:?}"
        );
    }

    #[test]
    fn the_plan_check_stops_marked_steps_for_peers_that_may_not_have_them() {
        use crate::trust::{M365Grant, TrustedPeer};
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        kb.write(
            "hr",
            &with_mark("Pay bands", &["HR".into(), "General".into()]),
            "",
        )
        .unwrap();
        let peer = |name: &str| PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: vec![ShareInfo {
                name: crate::shares::DATA_SHARE.into(),
                access: Access::ReadOnly,
                repo: None,
                links_read: true,
                checks: Vec::new(),
                worktrees: false,
                cargo_lock: false,
                mcp: Vec::new(),
                mcp_about: Default::default(),
                team: false,
                pull_requests: false,
                pull_request_takeover: false,
                pull_request_approval: false,
                toolchain: None,
                tools: Vec::new(),
                ci_checks: Vec::new(),
                github_check: None,
                task_limit: None,
                tasks: None,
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
        };
        let granted = |labels: &[&str]| {
            Some(M365Grant {
                labels: labels.iter().map(|l| (*l).to_owned()).collect(),
                tools: false,
            })
        };
        let peers = vec![peer("open"), peer("plain"), peer("wide"), peer("helper")];
        let mut trust = TrustStore::default();
        let grants = [
            granted(&["general", "hr"]),
            None,
            granted(&["General"]),
            None,
        ];
        for (p, m365) in peers.iter().zip(grants) {
            trust.allow(TrustedPeer {
                name: p.name.clone(),
                id: p.id,
                addrs: Default::default(),
                can_delegate: false,
                can_upgrade: false,
                can_control: false,
                paused: false,
                tasks_per_hour: 5,
                access: Access::ReadOnly,
                shares: vec![crate::shares::DATA_SHARE.into()],
                m365,
                own: false,
                github: None,
                agents: Vec::new(),
            });
            // On managed machines: only their grants can keep Microsoft 365 content from them.
            told_machine(&mut trust, &p.id, Management::Managed);
        }
        let id = |name: &str| peers.iter().find(|p| p.name == name).unwrap().id;
        let recipients = Recipients::new(trust, vec![id("helper")]);
        let mut squads = SquadStore::default();
        squads
            .set("mixed", vec!["open".into(), "wide".into()])
            .unwrap();
        squads
            .set("friends", vec!["open".into(), "helper".into()])
            .unwrap();
        let errors = |text: &str| -> Vec<String> {
            preflight(
                &Plan::parse(text).unwrap(),
                &peers,
                &squads,
                &kb,
                &skills,
                &recipients,
            )
            .into_iter()
            .filter(|p| p.error)
            .map(|p| [vec![p.message], p.details].concat().join("\n"))
            .collect()
        };

        assert!(
            errors("a @open context=hr do").is_empty(),
            "labels match without case"
        );
        assert!(
            errors("a @helper context=hr do").is_empty(),
            "a digital worker is the owner's"
        );
        assert!(errors("a #friends context=hr do").is_empty());
        assert!(
            errors("a @plain do").is_empty(),
            "nothing marked, nothing to refuse"
        );

        let found = errors("a @plain context=hr do");
        assert_eq!(found.len(), 1, "{found:?}");
        for part in [
            "step 'a'".to_owned(),
            "plain may not receive".to_owned(),
            "labels: HR, General".to_owned(),
            "no Microsoft 365 grant".to_owned(),
            format!(
                "proofkin peers allow {} --name plain --m365 HR,General",
                id("plain")
            ),
        ] {
            assert!(found[0].contains(&part), "{part}: {}", found[0]);
        }

        let found = errors("a @wide context=hr do");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("grant doesn't include HR"),
            "{}",
            found[0]
        );
        assert!(found[0].contains("--m365 General,HR"), "{}", found[0]);

        let found = errors("a @helper context=hr do\nb after a @plain do");
        assert_eq!(found.len(), 1, "after a marked step: {found:?}");
        assert!(
            found[0].contains("step 'b'") && found[0].contains("plain"),
            "{found:?}"
        );
        let found = errors("a @helper context=hr do\nb after a approve @plain Approve it");
        assert_eq!(found.len(), 1, "a person's approval sees it too: {found:?}");

        let found = errors("a #mixed context=hr do");
        assert_eq!(found.len(), 1, "any member the squad may pick: {found:?}");
        assert!(found[0].contains("wide may not receive"), "{}", found[0]);
    }

    /// The plan check says Microsoft 365 content members may not receive once per cause, not
    /// once per member and step (#2562): its steps and members by name, each member's ID and
    /// grant command folded in its details, and running without that content first, as a fix
    /// that takes only the marked topics out of `context=`. A member on a personal machine is
    /// never offered a grant.
    #[test]
    fn microsoft_365_content_errors_come_once_per_cause_and_never_offer_a_personal_machine_a_grant()
    {
        use crate::device::Management;
        use crate::trust::{M365Grant, TrustedPeer};
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        kb.write("hr", &with_mark("Pay bands", &["HR".into()]), "")
            .unwrap();
        kb.write("notes", "Own notes.", "").unwrap();
        let members = [
            ("ann", None, Management::Managed),
            ("bo", None, Management::Managed),
            ("cy", None, Management::Unknown),
            ("home", None, Management::Personal),
            ("gen", Some("General"), Management::Managed),
        ];
        let peers: Vec<PeerInfo> = members
            .iter()
            .map(|(name, ..)| any_peer(name, vec![Provider::Copilot], &[crate::shares::DATA_SHARE]))
            .collect();
        let mut trust = TrustStore::default();
        for (peer, (_, label, management)) in peers.iter().zip(members) {
            trust.allow(TrustedPeer {
                name: peer.name.clone(),
                id: peer.id,
                addrs: Default::default(),
                can_delegate: false,
                can_upgrade: false,
                can_control: false,
                paused: false,
                tasks_per_hour: 5,
                access: Access::ReadOnly,
                shares: vec![crate::shares::DATA_SHARE.into()],
                m365: label.map(|l| M365Grant {
                    labels: vec![l.to_owned()],
                    tools: false,
                }),
                own: false,
                github: None,
                agents: Vec::new(),
            });
            told_machine(&mut trust, &peer.id, management);
        }
        let recipients = Recipients::new(trust, Vec::new());
        let mut squads = SquadStore::default();
        squads
            .set(
                "team",
                members.iter().map(|(n, ..)| (*n).to_owned()).collect(),
            )
            .unwrap();
        let content = |text: &str| -> Vec<Problem> {
            preflight(
                &Plan::parse(text).unwrap(),
                &peers,
                &squads,
                &kb,
                &skills,
                &recipients,
            )
            .into_iter()
            .filter(|p| p.code == Some("m365-content"))
            .collect()
        };

        let found = content("spec #team context=notes,hr do\nproto after spec #team do");
        assert_eq!(
            found.len(),
            3,
            "no grant, outside the grant, personal: {found:#?}"
        );
        let run_without = Fix {
            label: "Run without that content".to_owned(),
            edits: vec![Edit::Remove {
                step: "spec".to_owned(),
                option: "context=hr".to_owned(),
            }],
        };
        for problem in &found {
            assert!(problem.error, "{problem:?}");
            assert_eq!(problem.step.as_deref(), Some("spec"));
            assert_eq!(
                problem.fixes,
                std::slice::from_ref(&run_without),
                "{problem:?}"
            );
            for part in [
                "steps 'spec' and 'proto' get Microsoft 365 content (labels: HR)",
                "Run without that content",
            ] {
                assert!(
                    problem.message.contains(part),
                    "{part}: {}",
                    problem.message
                );
            }
            assert!(
                !problem.message.contains("peers allow"),
                "{}",
                problem.message
            );
        }
        let id = |name: &str| peers.iter().find(|p| p.name == name).unwrap().id;
        let cause = |part: &str| {
            found
                .iter()
                .find(|p| p.message.contains(part))
                .unwrap_or_else(|| panic!("{part}: {found:#?}"))
        };
        let no_grant = cause("that ann, bo and cy may not receive");
        assert!(
            no_grant
                .message
                .contains("none of them has a Microsoft 365 grant"),
            "{}",
            no_grant.message
        );
        assert!(
            no_grant
                .message
                .contains("if you decide they may have it, grant it")
        );
        assert_eq!(no_grant.details.len(), 3, "{:?}", no_grant.details);
        for (detail, name) in no_grant.details.iter().zip(["ann", "bo", "cy"]) {
            let command = format!("{name}: proofkin peers allow {} --name {name}", id(name));
            assert!(detail.starts_with(&command), "{detail}");
            assert!(detail.ends_with("--m365 HR"), "{detail}");
        }
        let personal = cause("that home may not receive");
        assert!(
            personal.message.contains(
                "home may not receive: it is a personal machine, and Microsoft 365 content \
                 stays on managed machines"
            ),
            "{}",
            personal.message
        );
        assert_eq!(
            personal.details,
            [format!(
                "home ({}): a personal machine, no grant",
                id("home")
            )]
        );
        let outside = cause("that gen may not receive");
        assert!(
            outside
                .message
                .contains("that gen may not receive: its grant doesn't include HR"),
            "{}",
            outside.message
        );
        assert_eq!(outside.details.len(), 1);
        assert!(
            outside.details[0].ends_with("--m365 General,HR"),
            "{:?}",
            outside.details
        );

        // Running without it: no such error is left.
        assert!(content("spec #team context=notes do\nproto after spec #team do").is_empty());
    }

    /// The plan check warns of the owner's knowledge a step would take to a peer outside its
    /// sharing scope (#1551), for any peer the step may run on: a member of its squad, or of a
    /// pinned step's fallback squad, its peer connected or not; never for the owner's own. It
    /// names the topic by its name, scope, size and hash, never its text.
    #[test]
    fn the_plan_check_warns_of_knowledge_outside_its_scope_for_any_peer_a_step_may_run_on() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        kb.write("notes", "Own notes.", "").unwrap();
        let peers: Vec<PeerInfo> = ["mine", "theirs", "other"]
            .into_iter()
            .map(|name| any_peer(name, vec![Provider::Copilot], &[crate::shares::DATA_SHARE]))
            .collect();
        let recipients = Recipients::new(TrustStore::default(), vec![peers[0].id]);
        let mut squads = SquadStore::default();
        squads.set("ours", vec!["mine".into()]).unwrap();
        squads
            .set("mixed", vec!["mine".into(), "theirs".into()])
            .unwrap();
        squads
            .set("others", vec!["theirs".into(), "other".into()])
            .unwrap();
        let warned = |text: &str| -> Vec<String> {
            let plan = Plan::parse(text).unwrap();
            preflight(&plan, &peers, &squads, &kb, &skills, &recipients)
                .into_iter()
                .filter(|p| p.message.contains("outside its sharing scope"))
                .inspect(|p| assert!(!p.error && p.step.as_deref() == Some("a"), "{p:?}"))
                .map(|p| p.message)
                .collect()
        };

        assert!(warned("a @mine context=notes do").is_empty());
        assert!(warned("a #ours context=notes do").is_empty());
        let hash = crate::evidence::sha256_hex(b"Own notes.");
        let topic = format!("topic notes (own, 10 characters, SHA-256 {}…)", &hash[..12]);
        let waits = "the step waits for your approval to share it, and runs without it if you \
                     refuse";
        assert_eq!(
            warned("a #mixed context=notes do"),
            [format!(
                "{topic} is outside its sharing scope for theirs: when it goes to theirs, {waits}"
            )]
        );
        assert_eq!(
            warned("a #others context=notes do"),
            [format!(
                "{topic} is outside its sharing scope for other, theirs: when it goes to one of \
                 them, {waits}"
            )]
        );
        for pinned in ["mine", "gone"] {
            let found = warned(&format!("a @{pinned} or #mixed context=notes do"));
            assert_eq!(found.len(), 1, "{pinned}: {found:?}");
            assert!(
                found[0].starts_with(&format!("{topic} is outside its sharing scope for theirs:")),
                "{pinned}: {}",
                found[0]
            );
        }
        let text = format!("{:?}", warned("a #others context=notes do"));
        assert!(!text.contains("Own notes."), "{text}");
    }

    /// #2300: the plan check refuses a step that asks to change paths no task may change
    /// wherever it runs, naming each with the policy's reason: a credential file (in
    /// `.proofkin/` too), tool configuration that could run code, or a path outside its folder.
    /// It counts what a step changes as the overlap warnings do, so a step passes that names
    /// such a path only to read it (after "Read first:", "Follow" or "see"), that names the
    /// `.proofkin/` files it changes, or that changes no file, as a sign-off.
    #[test]
    fn the_plan_check_refuses_a_step_that_asks_to_change_paths_no_task_may_change() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let peers = [any_peer("w", vec![Provider::Copilot], &["app"])];
        let check = |text: &str| -> Vec<Problem> {
            let plan = Plan::parse(text).unwrap();
            let squads = SquadStore::default();
            preflight(&plan, &peers, &squads, &kb, &skills, &Recipients::default())
        };
        let found = check(
            "work @w:app Update .vscode/tasks.json and config/.env.local, add .proofkin/x.pem \
             and ../api/src/main.rs, and fix src/main.rs",
        );
        let refused = [
            ("../api/src/main.rs", "is outside the workspace"),
            (".proofkin/x.pem", "may contain credentials"),
            (
                ".vscode/tasks.json",
                "is tool configuration that could run code",
            ),
            ("config/.env.local", "may contain credentials"),
        ];
        assert_eq!(found.len(), refused.len(), "{found:?}");
        for (problem, (path, rule)) in found.iter().zip(refused) {
            let why = crate::llm::policy::change_refusal(path).unwrap_or_default();
            assert!(why.starts_with(&format!("{path} {rule}")), "{why}");
            let message = &problem.message;
            assert!(
                problem.error
                    && problem.step.as_deref() == Some("work")
                    && message.starts_with("it asks to change a path no task may change: ")
                    && message.contains(&why),
                "{problem:?}"
            );
        }

        for text in [
            "work @w:app Add a rule to .proofkin/plan-conventions.md and create \
             .proofkin/skills/web.md",
            "work @w:app Add a test that the policy refuses credential files in .proofkin/ \
             (see .proofkin/x.pem). Read first: .vscode/tasks.json. Follow ../docs/rules.md.",
            "work @w:app Fix the parser\nok after work approve @me Check .vscode/tasks.json",
        ] {
            let found = check(text);
            assert!(found.is_empty(), "{text}: {found:?}");
        }
    }

    /// What the plan check finds in plan `text`, whose steps run on w, which serves Copilot in
    /// its folder app.
    fn checked_on_w(text: &str) -> Vec<Problem> {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let peers = [any_peer("w", vec![Provider::Copilot], &["app"])];
        let plan = Plan::parse(text).unwrap();
        let squads = SquadStore::default();
        preflight(&plan, &peers, &squads, &kb, &skills, &Recipients::default())
    }

    /// The plan check's error on a step that asks to change `path`, which no task may change for
    /// the policy's reason `why`.
    fn refused_change(path: &str, why: &str) -> String {
        format!(
            "it asks to change a path no task may change: {path} {why}. If it only reads or \
             mentions the path, name it after \"Read first:\", \"Follow\" or \"see\""
        )
    }

    fn save_review(runs: &std::path::Path, n: u64) {
        use crate::run_ledger::{
            Execution, RunLedger, Split, StepEnd, StepLedger, TaskEnd, VERSION,
        };

        let id = format!("run-{n}");
        let plan = Plan::parse("audit @other:app Review the patch").unwrap();
        let record = serde_json::json!({ "id": id, "steps": [{ "step": plan.steps[0] }] });
        let ms = (64 + n) * 60_000;
        let step = StepLedger {
            ended: Some(StepEnd::Done),
            executions: vec![Execution {
                run: id.clone(),
                member: "other".into(),
                end: Some(TaskEnd::Finished),
                split: Split {
                    wall_ms: ms,
                    model_ms: ms,
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        };
        let ledger = RunLedger {
            version: VERSION,
            run: id.clone(),
            steps: BTreeMap::from([("audit".into(), step)]),
            ..Default::default()
        };
        std::fs::create_dir(runs.join(&id)).unwrap();
        std::fs::write(runs.join(&id).join("run.json"), record.to_string()).unwrap();
        std::fs::write(
            RunLedger::path(runs, &id),
            serde_json::to_vec(&ledger).unwrap(),
        )
        .unwrap();
    }

    fn check_timeouts(runs: &std::path::Path, text: &str) -> Vec<String> {
        let kb = KnowledgeBase::new(runs.join("kb"));
        let skills = Skills::new(runs.join("skills"));
        let mut peer = any_peer(
            "w",
            vec![Provider::Copilot, Provider::Claude],
            &["app", "web"],
        );
        peer.shares[0].team = true;
        let mut squads = SquadStore::default();
        squads.set("dev", vec!["w".into()]).unwrap();
        let recipients = Recipients {
            runs_dir: Some(runs.to_owned()),
            ..Default::default()
        };
        let plan = Plan::parse(text).unwrap();
        preflight(&plan, &[peer], &squads, &kb, &skills, &recipients)
            .into_iter()
            .map(|p| {
                assert!(!p.error && !p.info, "{p:?}");
                format!("{}: {}", p.step.unwrap(), p.message)
            })
            .collect()
    }

    #[test]
    fn the_plan_check_warns_only_below_the_measured_p90_including_the_model_default() {
        let dir = tempfile::tempdir().unwrap();
        for n in 1..=10 {
            save_review(dir.path(), n);
        }
        // The ninth of 65..=74 minutes is 73, not the 75 a drafter would round it up to.
        let text = "audit @w:app timeout=45m Review it\n\
                    review-equal @w:app timeout=73m Inspect it\n\
                    review-above @w:app timeout=74m Inspect it\n\
                    review-default @w:app Inspect it\n\
                    review-unlimited @w:app using claude Inspect it\n\
                    review-team team @w:app timeout=1m Inspect it";
        assert_eq!(
            check_timeouts(dir.path(), text),
            [
                "audit: timeout=45m is below 73m for review steps in app \
                 (p90 of the last 10 passing steps)",
                "review-default: default timeout of 1h is below 73m for review steps in app \
                 (p90 of the last 10 passing steps)",
            ]
        );
    }

    #[test]
    fn a_squad_timeout_warning_needs_ten_passes_for_that_role_in_that_folder() {
        let dir = tempfile::tempdir().unwrap();
        let text = "review #dev:app timeout=1m Inspect it\n\
                    review-web #dev:web timeout=1m Inspect it\n\
                    patch #dev:app timeout=1m Fix it";
        assert!(check_timeouts(dir.path(), text).is_empty());
        for n in 1..=9 {
            save_review(dir.path(), n);
        }
        save_review(dir.path(), 11);
        std::fs::write(
            crate::run_ledger::RunLedger::path(dir.path(), "run-11"),
            "{",
        )
        .unwrap();
        assert!(check_timeouts(dir.path(), text).is_empty());
        save_review(dir.path(), 10);
        assert_eq!(
            check_timeouts(dir.path(), text),
            ["review: timeout=1m is below 73m for review steps in app \
              (p90 of the last 10 passing steps)"]
        );
    }

    /// #2490: the plan check notes each review step with checks and one attempt (by its name or
    /// its text, `attempts=1` or none), with a fix that gives it `attempts=2`; a review with more
    /// attempts, one without checks, a step that doesn't review and a sign-off get no note.
    #[test]
    fn the_plan_check_notes_a_review_step_with_one_attempt() {
        let text = "build @w:app verify=test Build it\n\
                    review after build @w:app apply=build verify=test Check the whole change\n\
                    review-a after build @w:app apply=build verify=test attempts=1 Check it\n\
                    check after build @w:app apply=build verify=test Review the whole change\n\
                    review-b after build @w:app apply=build verify=test attempts=2 Check it\n\
                    review-c after build @w:app apply=build Check it\n\
                    ok after review approve @me Review it";
        let noted: Vec<Problem> = checked_on_w(text)
            .into_iter()
            .filter(|p| p.code == Some("review-attempts"))
            .collect();
        let steps: Vec<&str> = noted.iter().filter_map(|p| p.step.as_deref()).collect();
        assert_eq!(steps, ["review", "review-a", "check"], "{noted:?}");
        for note in &noted {
            assert!(note.info && !note.error, "{note:?}");
            assert!(note.message.contains("`attempts=2`"), "{note:?}");
            assert_eq!(
                note.fixes,
                [Fix {
                    label: "Give it attempts=2".into(),
                    edits: vec![Edit::Add {
                        step: note.step.clone().unwrap(),
                        option: "attempts=2".into(),
                    }],
                }]
            );
        }
    }

    /// #2443: the plan check refuses a step that asks to change `.git/hooks/pre-commit`, tool
    /// configuration that could run code whose name has no extension, with the reason its task
    /// would be given. A step that names the hook only to read passes.
    #[test]
    fn the_plan_check_refuses_a_step_that_asks_to_change_a_git_hook() {
        let found = checked_on_w("work @w:app Update .git/hooks/pre-commit to run cargo fmt");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].error && found[0].step.as_deref() == Some("work"),
            "{found:?}"
        );
        let why = "is tool configuration that could run code; edit it yourself";
        assert_eq!(
            found[0].message,
            refused_change(".git/hooks/pre-commit", why)
        );
        let read = checked_on_w("work @w:app Fix src/main.rs. Read first: .git/hooks/pre-commit.");
        assert!(read.is_empty(), "{read:?}");
    }

    /// #2443: the plan check refuses a step that asks to change `.env`, a credential file whose
    /// name has no extension, with the reason its task would be given. A step passes that names
    /// it only to read or changes a template (`.env.example`), and so does one with a word such
    /// as `credentials`, or a call such as `.env("HOME", …)`, which name no file.
    #[test]
    fn the_plan_check_refuses_a_step_that_asks_to_change_a_dot_env_file() {
        let found = checked_on_w("work @w:app Add the API token to .env");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].error && found[0].step.as_deref() == Some("work"),
            "{found:?}"
        );
        assert_eq!(
            found[0].message,
            refused_change(".env", "may contain credentials")
        );
        for text in [
            "work @w:app Fix src/main.rs (see .env) and update .env.example",
            "work @w:app Fix the credentials prompt in src/auth.rs",
            "work @w:app Set the home with `.env(\"HOME\", home)` in tests/ui.rs",
        ] {
            let found = checked_on_w(text);
            assert!(found.is_empty(), "{text}: {found:?}");
        }
    }

    /// The plan check refuses a step that asks to change `.gitmodules`, a protected file whose
    /// bare name is the repository's own, with the reason its task would be given, before the
    /// run; a step that only reads it passes.
    #[test]
    fn the_plan_check_refuses_a_step_that_asks_to_change_gitmodules() {
        let found =
            checked_on_w("work @w:app Update .gitmodules to point the submodule at the fork");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].error && found[0].step.as_deref() == Some("work"),
            "{found:?}"
        );
        let why = "is tool configuration that could run code; edit it yourself";
        assert_eq!(found[0].message, refused_change(".gitmodules", why));
        let read = checked_on_w("work @w:app Fix src/main.rs. Read first: .gitmodules.");
        assert!(read.is_empty(), "{read:?}");
    }

    /// A pull request in acme/web and one in acme/app, with a sign-off of the owner's.
    const TWO_PULLS: &str = "web @w:web Show the orders\n\
                             ok after web approve @me Fine?\n\
                             ship-web after ok pr @w:web\n\
                             app @w:app List the orders\n\
                             ship-app after app pr @w:app\n";

    /// What the plan check says of who merges and who signs off in `owner`'s plan `text`, as
    /// [`said`] has it. Worker w shares folder web of acme/web, app of acme/app and docs of no
    /// repository. The plan checks out.
    fn kept_with_owner(owner: &Profile, text: &str) -> Vec<(String, bool, String)> {
        let mut peer = any_peer("w", vec![Provider::Copilot], &["web", "app", "docs"]);
        for share in &mut peer.shares {
            share.pull_requests = true;
            share.links_read = true;
        }
        peer.shares[0].repo = Some("acme/web".into());
        peer.shares[1].repo = Some("acme/app".into());
        let recipients = Recipients {
            owner: Some(owner.clone().into()),
            ..Default::default()
        };
        let kb = KnowledgeBase::new(owner.dir.join("kb"));
        let skills = Skills::new(owner.dir.join("skills"));
        let plan = Plan::parse(text).unwrap();
        let squads = SquadStore::default();
        let found = preflight(&plan, &[peer], &squads, &kb, &skills, &recipients);
        assert!(found.iter().all(|p| !p.error), "{found:?}");
        found
            .into_iter()
            .filter(|p| p.code == Some("owner-keeps"))
            .map(|p| (p.step.unwrap(), p.info, p.message))
            .collect()
    }

    /// `message` on `step`, as a note or else as a warning.
    fn said(step: &str, note: bool, message: &str) -> (String, bool, String) {
        (step.to_owned(), note, message.to_owned())
    }

    /// #4620: a project's setting keeps each of its plan's merges and sign-offs with the owner,
    /// and the plan check says so with the rule's reason, also of a plan that says it itself.
    #[test]
    fn the_plan_check_says_a_projects_setting_keeps_merges_and_sign_offs_with_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let owner = free_boss(dir.path());
        set_project(&owner, setting(true));
        let merges = "The owner merges: project shop keeps merges with the owner.";
        let signs_off = "The owner signs off: project shop keeps sign-offs with the owner.";
        let kept = [
            said("ok", true, signs_off),
            said("ship-web", true, merges),
            said("ship-app", true, merges),
        ];
        let without = format!("project: shop\n{TWO_PULLS}");
        assert_eq!(kept_with_owner(&owner, &without), kept);
        let with = without
            .replace("project: shop\n", "project: shop\ndelegate: off\n")
            .replace("pr @w:web", "pr @w:web merge=owner")
            .replace("pr @w:app", "pr @w:app merge=owner");
        assert_eq!(kept_with_owner(&owner, &with), kept);

        set_project(&owner, change(MergeKept::Owner, DelegateKept::Default));
        assert_eq!(kept_with_owner(&owner, &without), kept[1..]);
        set_project(&owner, change(MergeKept::Default, DelegateKept::Off));
        assert_eq!(kept_with_owner(&owner, &without), kept[..1]);
    }

    /// #4620: a repository's setting holds in a plan of no project, for the pull requests in
    /// that repository only and for the sign-offs of a plan with work in it.
    #[test]
    fn the_plan_check_says_a_repositorys_setting_keeps_its_merges_with_the_owner_in_no_project() {
        let dir = tempfile::tempdir().unwrap();
        let owner = free_boss(dir.path());
        set_repo(&owner, setting(true));
        let web = "repository github.com/acme/web keeps";
        assert_eq!(
            kept_with_owner(&owner, TWO_PULLS),
            [
                said(
                    "ok",
                    true,
                    &format!("The owner signs off: {web} sign-offs with the owner.")
                ),
                said(
                    "ship-web",
                    true,
                    &format!("The owner merges: {web} merges with the owner.")
                ),
            ]
        );
        let elsewhere = "app @w:app List the orders\nok after app approve @me Fine?\n\
                         ship after ok pr @w:app\ndocs @w:docs Say so\nput after docs pr @w:docs";
        assert_eq!(kept_with_owner(&owner, elsewhere), []);
    }

    /// #4620: with no setting of a project or a repository the plan check says nothing of it,
    /// whatever the boss's own setting and the plan say.
    #[test]
    fn the_plan_check_says_nothing_of_who_merges_without_a_projects_or_repositorys_setting() {
        let dir = tempfile::tempdir().unwrap();
        let owner = free_boss(dir.path());
        set_project(&owner, setting(false));
        let in_shop = format!("project: shop\n{TWO_PULLS}");
        let own_words = format!("delegate: off\n{TWO_PULLS}");
        for owner_by_default in [false, true] {
            if owner_by_default {
                owner.set_plan_merge(PlanMerge::Owner).unwrap();
                owner.set_delegate_signoffs(false).unwrap();
            }
            for text in [TWO_PULLS, in_shop.as_str(), own_words.as_str()] {
                assert_eq!(kept_with_owner(&owner, text), []);
            }
        }
    }

    /// #4620: a setting that can't be read is a warning that says so and that the owner merges
    /// and signs off: a damaged file, a project that is no longer there, and a repository that
    /// isn't known while its peer is away. The plan still checks out.
    #[test]
    fn the_plan_check_warns_that_the_owner_merges_when_a_setting_cant_be_read() {
        let both = |why: &str| {
            [
                said("ok", false, &format!("The owner signs off: {why}.")),
                said("ship-web", false, &format!("The owner merges: {why}.")),
                said("ship-app", false, &format!("The owner merges: {why}.")),
            ]
        };
        let dir = tempfile::tempdir().unwrap();
        let owner = free_boss(dir.path());
        let in_shop = format!("project: shop\n{TWO_PULLS}");
        assert_eq!(
            kept_with_owner(&owner, &in_shop),
            both("project shop's setting couldn't be read, as there is no such project")
        );
        std::fs::write(owner.projects_path(), "{").unwrap();
        assert_eq!(
            kept_with_owner(&owner, &in_shop),
            both("project shop's setting couldn't be read")
        );
        assert_eq!(kept_with_owner(&owner, TWO_PULLS), []);
        std::fs::write(RepoKeeps::path(&owner.dir), "{").unwrap();
        assert_eq!(
            kept_with_owner(&owner, TWO_PULLS),
            both("the repositories' settings couldn't be read")
        );

        std::fs::remove_file(RepoKeeps::path(&owner.dir)).unwrap();
        set_repo(&owner, setting(true));
        let plan = Plan::parse("work @away:web Do it\nship after work pr @away:web").unwrap();
        let recipients = Recipients {
            owner: Some(owner.into()),
            ..Default::default()
        };
        let found = owner_keeps_notes(&plan, &[], &SquadStore::default(), &recipients);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(!found[0].info && !found[0].error, "{found:?}");
        assert_eq!(
            found[0].message,
            "The owner merges: the repository's setting couldn't be read, as it isn't known which \
             repository this is."
        );
    }

    /// Issue #4770: the plan check says which peers can't review a pull request step's pull
    /// request and the step that is missing: of each its `reviewers=` names, and of those that
    /// offer when none of them can. The owner's own worker needs no proof, and a check without
    /// an agent, which knows no offers, says nothing of them.
    #[test]
    fn the_plan_check_says_which_peers_cant_review_a_steps_pull_request_and_what_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let mut peers = worktree_peers(&["w", "worker", "carol", "dave", "erin"]);
        for peer in &mut peers {
            peer.shares[0].repo = Some("github.com/acme/app".into());
        }
        let away = iroh::SecretKey::generate().public();
        let mut trust = TrustStore::default();
        let known = peers.iter().map(|p| (p.name.as_str(), p.id));
        for (name, id) in known.chain([("away", away)]) {
            trust.allow(crate::trust::TrustedPeer {
                name: name.into(),
                id,
                addrs: Default::default(),
                can_delegate: false,
                can_upgrade: false,
                can_control: false,
                paused: false,
                tasks_per_hour: 5,
                access: Access::ReadOnly,
                shares: Vec::new(),
                m365: None,
                own: name == "worker",
                github: None,
                agents: Vec::new(),
            });
        }
        let id = |name: &str| peers.iter().find(|p| p.name == name).unwrap().id;
        // Erin proved her account, so GitHub can ask her, but her agent offers no reviews.
        let erin = crate::trust::GithubAccount::parse("erin-gh").unwrap();
        trust.prove(&id("erin"), &erin, 1);
        let judged = |offering: &[&str]| {
            let offers = peers.iter().map(|peer| {
                let offer = crate::pulls::peer_review::ReviewerInfo {
                    host: "github.com".into(),
                    repo: "acme/app".into(),
                    engine: "copilot-review".into(),
                    model: None,
                    login: format!("{}-gh", peer.name),
                    checks: false,
                    approve: None,
                    comment_only: false,
                    says_taken: false,
                };
                let offers = offering.contains(&peer.name.as_str()).then_some(offer);
                (peer.id, peer.name.clone(), offers.into_iter().collect())
            });
            let records = crate::account_proof::OwnersRecords {
                accounts: vec![crate::trust::GithubAccount::parse("worker-gh").unwrap()],
                workers: vec![id("worker")],
            };
            let offers = offers.collect();
            crate::agent::JudgedOffers::for_test("boss", &trust, records, offers)
        };
        let check = |reviewers: &str, offering: Option<&[&str]>| -> Vec<Problem> {
            let text = format!("a @w:app Fix it\np after a pr @w:app {reviewers}");
            let mut recipients = Recipients::new(trust.clone(), Vec::new());
            recipients.judged_offers = offering.map(|o| std::sync::Arc::new(judged(o)));
            let plan = Plan::parse(&text).unwrap();
            let squads = SquadStore::default();
            preflight(&plan, &peers, &squads, &kb, &skills, &recipients)
                .into_iter()
                .filter(|p| {
                    p.message.contains("reviewers= names")
                        || p.message.contains("review the pull request")
                })
                .inspect(|p| assert!(!p.error && p.step.as_deref() == Some("p"), "{p:?}"))
                .collect()
        };
        let all: &[&str] = &["worker", "carol", "dave"];

        // Another person's peer without a proven account, and one that isn't connected.
        let found = check("reviewers=carol", Some(all));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(!found[0].info);
        assert_eq!(
            found[0].message,
            "reviewers= names carol, but it can't review the pull request: carol hasn't proven it \
             signs in to GitHub as github.com/carol-gh; on carol's machine, run for its profile: \
             proofkin github signing-key --add; then here: proofkin peers verify carol"
        );
        let found = check("reviewers=away", Some(all));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            found[0].message,
            "reviewers= names away, but it can't review the pull request: away isn't connected; \
             start away's agent, so that it connects"
        );
        // GitHub still asks the account erin proved, which the note says.
        let found = check("reviewers=erin", Some(all));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].info, "{found:?}");
        for part in [
            "erin doesn't offer to review github.com/acme/app's pull requests",
            "proofkin share reviews acme/app on --for boss",
            "GitHub still asks erin-gh to review it",
        ] {
            assert!(found[0].message.contains(part), "{part}: {found:?}");
        }

        // The owner's own worker reviews without a proof, whether or not it is named.
        for reviewers in ["reviewers=worker", ""] {
            let found = check(reviewers, Some(all));
            assert!(found.is_empty(), "{reviewers}: {found:?}");
        }
        // No peer that offers can.
        let found = check("", Some(&["carol", "dave"]));
        assert_eq!(found.len(), 1, "{found:?}");
        let said = &found[0].message;
        assert!(
            said.starts_with(
                "no peer can review the pull request, though carol, dave offer to review \
                 acme/app's: carol hasn't proven it"
            ) && said.contains("dave hasn't proven it"),
            "{said}"
        );
        assert!(check("", Some(&[])).is_empty());
        assert!(check("", None).is_empty());
        let unknown = check("reviewers=carol", None);
        assert!(
            unknown.iter().all(|p| !p.message.contains("can't review")),
            "{unknown:?}"
        );
    }
}
