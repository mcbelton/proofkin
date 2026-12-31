//! The base branch's merge rules a pull request step's pull request doesn't meet yet (#2496).
//! A step reads the base branch's effective rules when it opens its pull request, and again
//! whenever GitHub says its merge state is `BLOCKED`: the rules of its rulesets (GitHub's
//! `rules/branches` answer includes the organization's), its classic branch protection, and
//! the repository's merge settings, kept a few minutes per repository. Its progress, its card
//! and Settings › Merging then name what blocks the merge, rather than "GitHub's required
//! reviews or checks": the unresolved conversations, with links to them, the approvals still
//! needed (see [`super::approvals`]), a required check that is pending or never started, and
//! signed commits, linear history, required deployments or a merge queue.
//!
//! The boss, before it merges a plan pull request, waits for what the rules still need, and
//! reads them again when its repository's GitHub events say they changed ([`RulesWait`],
//! #2522).
//!
//! Doctor's and Connect's report of the rules (`RulesSeen`, see [`crate::repo_fit`]) and the
//! approval policy read the rulesets and the protection the same way, through
//! [`read_branch`].
//!
//! On Azure Repos, the base branch's rules are its blocking branch policies (see [`azure`]):
//! comment requirements are the conversations rule, and a merge strategy policy limits the
//! merge types the boss may complete a pull request with ([`MergeRules::azure_merge`]). What
//! each policy still needs of a pull request is in its status ([`UnmetPolicy`]), as Azure
//! DevOps evaluates it.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::approvals::{Hub, Policy, add_protection, add_rules, branch_path, said};
use crate::protocol::{MergeRule, RuleLink};
use crate::repo_fit::{CheckSource, RequiredCheck};

mod wait;

pub use wait::{RULE_EVENTS, RulesWait};

/// How long a repository's rules are kept before a step reads them again.
pub const RULES_KEPT: Duration = Duration::from_secs(5 * 60);

/// How many links one rule lists at most.
const MAX_LINKS: usize = 10;

/// The GitHub App ID of GitHub Actions, as rulesets and branch protection name a required
/// check's source.
const GITHUB_ACTIONS_APP: u64 = 15368;

/// The merge rules of a branch, from its rulesets and its classic branch protection, as far as
/// this account can read them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchRules {
    /// What it requires of approvals (without the code owners' paths, which depend on a pull
    /// request's changes).
    pub policy: Policy,
    /// Conversations must be resolved.
    pub conversations: bool,
    /// The checks it requires, rulesets' first.
    pub checks: Vec<RequiredCheck>,
    pub signatures: bool,
    pub linear_history: bool,
    /// The environments a pull request's head must be deployed to.
    pub deployments: Vec<String>,
    /// A pull request merges through GitHub's merge queue.
    pub merge_queue: bool,
    /// The merge methods its rulesets allow (`merge`, `squash`, `rebase`); none: any.
    pub merge_methods: Option<Vec<String>>,
    /// Why its rulesets couldn't be read, in GitHub's words.
    pub rules_error: Option<String>,
    /// Why its classic branch protection couldn't be read, in GitHub's words. A branch without
    /// protection isn't an error.
    pub protection_error: Option<String>,
}

impl BranchRules {
    /// Adds the rules of the branch's rulesets, as `GET /repos/{o}/{r}/rules/branches/{branch}`
    /// answers them.
    fn add_rulesets(&mut self, rules: &Value) {
        add_rules(&mut self.policy, rules);
        for rule in rules.as_array().into_iter().flatten() {
            let p = &rule["parameters"];
            match rule["type"].as_str() {
                Some("pull_request") => {
                    self.conversations |= p["required_review_thread_resolution"] == true;
                    if let Some(methods) = p["allowed_merge_methods"].as_array() {
                        let methods: Vec<String> = methods
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_ascii_lowercase)
                            .collect();
                        self.merge_methods = Some(match self.merge_methods.take() {
                            Some(before) => before
                                .into_iter()
                                .filter(|method| methods.contains(method))
                                .collect(),
                            None => methods,
                        });
                    }
                }
                Some("required_status_checks") => {
                    for check in p["required_status_checks"].as_array().into_iter().flatten() {
                        self.require(&check["context"], &check["integration_id"]);
                    }
                }
                Some("required_signatures") => self.signatures = true,
                Some("required_linear_history") => self.linear_history = true,
                Some("required_deployments") => {
                    let environments = p["required_deployment_environments"].as_array();
                    for environment in environments.into_iter().flatten() {
                        self.deploy(environment);
                    }
                }
                Some("merge_queue") => self.merge_queue = true,
                _ => {}
            }
        }
    }

    /// Adds classic branch protection, as `GET /repos/{o}/{r}/branches/{branch}/protection`
    /// answers it.
    fn add_protection(&mut self, protection: &Value) {
        add_protection(&mut self.policy, protection);
        self.conversations |= protection["required_conversation_resolution"]["enabled"] == true;
        self.signatures |= protection["required_signatures"]["enabled"] == true;
        self.linear_history |= protection["required_linear_history"]["enabled"] == true;
        let required = &protection["required_status_checks"];
        let checks = required["checks"].as_array();
        for check in checks.into_iter().flatten() {
            self.require(&check["context"], &check["app_id"]);
        }
        if checks.is_none() {
            for context in required["contexts"].as_array().into_iter().flatten() {
                self.require(context, &Value::Null);
            }
        }
    }

    fn require(&mut self, name: &Value, app: &Value) {
        let Some(name) = name.as_str().filter(|n| !n.trim().is_empty()) else {
            return;
        };
        let check = RequiredCheck {
            name: plain(name),
            source: match app.as_u64() {
                Some(GITHUB_ACTIONS_APP) => CheckSource::GithubActions,
                Some(_) => CheckSource::OtherApp,
                None => CheckSource::AnySource,
            },
        };
        if !self.checks.contains(&check) {
            self.checks.push(check);
        }
    }

    /// Adds an Azure Repos branch's blocking policies, as `az repos policy list` lists their
    /// configurations: comment requirements as the conversations rule, the minimum number of
    /// reviewers as approvals, build validations as required checks, and a merge strategy
    /// policy's merge types as the merge methods allowed.
    fn add_azure(&mut self, configs: &Value) {
        use crate::azure_repos::{PolicyKind, blocking, policy_kind};
        for config in configs.as_array().into_iter().flatten() {
            if !blocking(config) {
                continue;
            }
            let settings = &config["settings"];
            match policy_kind(config) {
                PolicyKind::Comments => self.conversations = true,
                PolicyKind::MinimumReviewers => {
                    let count = settings["minimumApproverCount"].as_u64().unwrap_or(1);
                    let count = u32::try_from(count).unwrap_or(u32::MAX);
                    self.policy.required = self.policy.required.max(count);
                }
                PolicyKind::Build => {
                    let check = RequiredCheck {
                        name: plain(&crate::azure_repos::policy_name(config)),
                        source: CheckSource::BuildValidation,
                    };
                    if !self.checks.contains(&check) {
                        self.checks.push(check);
                    }
                }
                PolicyKind::MergeStrategy => {
                    let allowed: Vec<String> = AzureMerge::allowed_by(settings)
                        .into_iter()
                        .map(|merge| merge.name().to_owned())
                        .collect();
                    self.merge_methods = Some(match self.merge_methods.take() {
                        Some(before) => {
                            before.into_iter().filter(|m| allowed.contains(m)).collect()
                        }
                        None => allowed,
                    });
                }
                _ => {}
            }
        }
    }

    fn deploy(&mut self, environment: &Value) {
        if let Some(name) = environment.as_str().filter(|n| !n.trim().is_empty()) {
            let name = plain(name);
            if !self.deployments.contains(&name) {
                self.deployments.push(name);
            }
        }
    }
}

/// Reads the merge rules of branch `branch` of GitHub repository `slug`: its rulesets and its
/// classic branch protection. What it can't read is noted, not failed.
pub(crate) async fn read_branch(hub: &dyn Hub, slug: &str, branch: &str) -> BranchRules {
    let path = branch_path(branch);
    let mut rules = BranchRules::default();
    match hub
        .get(&format!("repos/{slug}/rules/branches/{path}"))
        .await
    {
        Ok(rulesets) => rules.add_rulesets(&rulesets),
        Err(error) => rules.rules_error = Some(said(&error)),
    }
    match hub
        .get(&format!("repos/{slug}/branches/{path}/protection"))
        .await
    {
        Ok(protection) => rules.add_protection(&protection),
        Err(error) if format!("{error:#}").contains("Branch not protected") => {}
        Err(error) => rules.protection_error = Some(said(&error)),
    }
    rules
}

/// The repository's merge settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeSettings {
    pub merge_commit: bool,
    pub squash: bool,
    pub rebase: bool,
    /// The method GitHub offers first (`MERGE`, `SQUASH` or `REBASE`).
    pub default: Option<String>,
}

const MERGE_SETTINGS: &str = "query MergeSettings($owner: String!, $name: String!) {
    repository(owner: $owner, name: $name) {
        mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed viewerDefaultMergeMethod
    }
}";

async fn read_settings(hub: &dyn Hub, slug: &str) -> anyhow::Result<MergeSettings> {
    let (owner, name) = slug
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("expected a GitHub owner/repo"))?;
    let reply = hub
        .graphql(MERGE_SETTINGS, json!({ "owner": owner, "name": name }))
        .await?;
    let repository = &reply.data["repository"];
    let allowed = |field: &str| repository[field].as_bool();
    match (
        allowed("mergeCommitAllowed"),
        allowed("squashMergeAllowed"),
        allowed("rebaseMergeAllowed"),
    ) {
        (Some(merge_commit), Some(squash), Some(rebase)) => Ok(MergeSettings {
            merge_commit,
            squash,
            rebase,
            default: repository["viewerDefaultMergeMethod"]
                .as_str()
                .map(str::to_owned),
        }),
        _ => anyhow::bail!(
            "{}",
            reply.errors.first().map_or_else(
                || "GitHub didn't report the repository's merge settings".to_owned(),
                |error| error.message.clone(),
            )
        ),
    }
}

/// The base branch's effective merge rules for a pull request step, with the repository's merge
/// settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeRules {
    pub branch: String,
    pub rules: BranchRules,
    pub settings: Option<MergeSettings>,
    /// Why the merge settings couldn't be read.
    pub settings_error: Option<String>,
    /// On Azure Repos, why the branch's policies couldn't be read, in Azure DevOps' words.
    pub policies_error: Option<String>,
    /// Where each required check comes from, by check, as far as the repository's workflows
    /// tell (see [`crate::github::labeled::check_start`]).
    pub starts: BTreeMap<String, CheckStart>,
    /// They are an Azure Repos branch's policies (see [`azure`]), not GitHub's rules.
    pub azure: bool,
}

/// The merge rules of branch `branch` of a repository on Azure Repos: its blocking branch
/// policies, as `az repos policy list` answered (`configs`), or why they couldn't be read.
pub(crate) fn azure(branch: &str, configs: anyhow::Result<Value>) -> MergeRules {
    let mut rules = MergeRules {
        branch: branch.to_owned(),
        azure: true,
        ..MergeRules::default()
    };
    match configs {
        Ok(configs) => rules.rules.add_azure(&configs),
        Err(error) => rules.policies_error = Some(said(&error)),
    }
    rules
}

/// A blocking Azure DevOps branch policy a pull request doesn't meet yet (#2496), as its
/// evaluation says: "build validation `CI` is still running", "1 of 2 approving reviews
/// still needed".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmetPolicy {
    pub rule: MergeRule,
    /// A person must act on it (approve, resolve, link a work item, fix what failed);
    /// otherwise Azure DevOps is still evaluating it, such as a build that runs.
    pub person: bool,
    /// It is the comment requirements policy: the step names the unresolved conversations
    /// instead when it can.
    pub comments: bool,
    /// Someone's approval meets it (see [`super::Status::approval`]).
    pub approval: bool,
}

/// Where a required check comes from: the workflow with its job, and the labels that start it
/// when a pull request's label does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckStart {
    pub workflow: String,
    pub labels: Vec<String>,
}

/// Reads the effective merge rules of branch `branch` of GitHub repository `slug` (without the
/// checks' starts, which need the repository's workflows).
pub(crate) async fn read(hub: &dyn Hub, slug: &str, branch: &str) -> MergeRules {
    let rules = read_branch(hub, slug, branch).await;
    let (settings, settings_error) = match read_settings(hub, slug).await {
        Ok(settings) => (Some(settings), None),
        Err(error) => (None, Some(said(&error))),
    };
    MergeRules {
        branch: branch.to_owned(),
        rules,
        settings,
        settings_error,
        policies_error: None,
        starts: BTreeMap::new(),
        azure: false,
    }
}

/// How long a reading of a repository's rules stays after [`RULES_KEPT`], for a later reading
/// that GitHub or Azure DevOps answered only in part not to replace it.
const RULES_STALE: Duration = Duration::from_secs(60 * 60);

/// Repositories' merge rules, kept [`RULES_KEPT`] by repository and branch.
#[derive(Default)]
pub struct RulesCache(Mutex<HashMap<String, (Instant, MergeRules)>>);

impl RulesCache {
    fn key(slug: &str, branch: &str) -> String {
        format!("{slug}#{branch}").to_lowercase()
    }

    /// The rules kept for `branch` of `slug`, while they're fresh.
    pub fn get(&self, slug: &str, branch: &str) -> Option<MergeRules> {
        let kept = self.0.lock().unwrap();
        kept.get(&Self::key(slug, branch))
            .filter(|(at, _)| at.elapsed() < RULES_KEPT)
            .map(|(_, rules)| rules.clone())
    }

    /// Keeps `rules`, just read for `branch` of `slug`, and returns the rules a step goes by:
    /// those, unless they couldn't read a part the last reading kept, even a stale one, could.
    /// Then the host didn't answer this time: the last reading stays, and isn't kept anew, so
    /// the next look reads again.
    pub fn keep(&self, slug: &str, branch: &str, rules: MergeRules) -> MergeRules {
        let mut kept = self.0.lock().unwrap();
        kept.retain(|_, (at, _)| at.elapsed() < RULES_KEPT + RULES_STALE);
        let key = Self::key(slug, branch);
        if let Some((_, last)) = kept.get(&key)
            && rules.reads_less_than(last)
        {
            return last.clone();
        }
        kept.insert(key, (Instant::now(), rules.clone()));
        rules
    }

    /// Lets the rules kept for `branch` of `slug` go stale, as they changed: [`Self::get`]
    /// no longer gives them, but [`Self::keep`] still goes by them when a new reading reads
    /// less.
    pub fn stale(&self, slug: &str, branch: &str) {
        let mut kept = self.0.lock().unwrap();
        let key = Self::key(slug, branch);
        match Instant::now().checked_sub(RULES_KEPT) {
            Some(stale) => {
                if let Some((at, _)) = kept.get_mut(&key) {
                    *at = (*at).min(stale);
                }
            }
            None => {
                kept.remove(&key);
            }
        }
    }
}

/// An unresolved conversation (review thread) on a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    /// Its first comment's link.
    pub url: Option<String>,
    /// Where it is: "src/lib.rs:12".
    pub location: String,
    /// Who started it: the one who resolves it once the step declined it.
    pub author: String,
    /// The step replied that it doesn't change what it asks, and leaves it to its author.
    pub declined: bool,
}

/// How a required check stands on a pull request's head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    Pending,
    Passed,
    Failed,
}

/// A check on a pull request's head, by its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadCheck {
    pub name: String,
    pub state: CheckState,
}

impl MergeRules {
    /// Whether the rules require anything of a pull request's conversations.
    pub fn conversations(&self) -> bool {
        self.rules.conversations
    }

    /// What of the conversations rule `open`, the pull request's unresolved conversations,
    /// doesn't meet: those the step declined, by author, for their authors to resolve, and the
    /// rest. Empty when the rules don't require them resolved, or none is open.
    pub fn conversations_unmet(&self, open: &[Conversation]) -> Vec<MergeRule> {
        if !self.rules.conversations || open.is_empty() {
            return Vec::new();
        }
        let mut unmet = Vec::new();
        let rest: Vec<&Conversation> = open.iter().filter(|c| !c.declined).collect();
        if !rest.is_empty() {
            unmet.push(MergeRule {
                text: count(rest.len(), "unresolved conversation"),
                links: links(&rest),
            });
        }
        let mut authors: Vec<&str> = Vec::new();
        for conversation in open.iter().filter(|c| c.declined) {
            if !authors
                .iter()
                .any(|seen| seen.eq_ignore_ascii_case(&conversation.author))
            {
                authors.push(&conversation.author);
            }
        }
        for author in authors {
            let theirs: Vec<&Conversation> = open
                .iter()
                .filter(|c| c.declined && c.author.eq_ignore_ascii_case(author))
                .collect();
            unmet.push(MergeRule {
                text: format!(
                    "{} to resolve {}",
                    plain(author),
                    count(theirs.len(), "conversation")
                ),
                links: links(&theirs),
            });
        }
        unmet
    }

    /// The required checks that haven't passed on a pull request's head, as `head` lists its
    /// checks; one missing from it hasn't started, unless the list isn't complete (none).
    pub fn checks_unmet(&self, head: Option<&[HeadCheck]>) -> Vec<MergeRule> {
        let mut unmet = Vec::new();
        for check in &self.rules.checks {
            let name = check.name.replace('`', "'");
            let text = match head.map(|head| head.iter().find(|c| c.name == check.name)) {
                Some(Some(found)) => match found.state {
                    CheckState::Passed => continue,
                    CheckState::Pending => format!("required check `{name}` is still running"),
                    CheckState::Failed => format!("required check `{name}` failed"),
                },
                Some(None) => {
                    let mut text = format!("required check `{name}` hasn't started");
                    if let Some(start) = self.starts.get(&check.name) {
                        text.push_str(&start.how());
                    }
                    text
                }
                None => continue,
            };
            unmet.push(MergeRule {
                text,
                links: Vec::new(),
            });
        }
        unmet
    }

    /// The rest of the rules, which a pull request step can't tell met or not: signed
    /// commits, linear history, deployments and the merge queue.
    pub fn others(&self) -> Vec<MergeRule> {
        let rules = &self.rules;
        let mut others = Vec::new();
        if rules.signatures {
            others.push("needs signed commits".to_owned());
        }
        if rules.linear_history {
            others.push("needs a linear history (no merge commits)".to_owned());
        }
        for environment in &rules.deployments {
            let environment = environment.replace('`', "'");
            others.push(format!("needs a successful deployment to `{environment}`"));
        }
        if rules.merge_queue {
            others.push("needs GitHub's merge queue".to_owned());
        }
        others
            .into_iter()
            .map(|text| MergeRule {
                text,
                links: Vec::new(),
            })
            .collect()
    }

    /// What couldn't be read, in words.
    pub fn unreadable(&self) -> Vec<String> {
        let mut unreadable = Vec::new();
        if let Some(said) = &self.rules.rules_error {
            unreadable.push(format!("the {} branch's rulesets: {said}", self.branch));
        }
        if let Some(said) = &self.rules.protection_error {
            unreadable.push(format!("its classic branch protection: {said}"));
        }
        if let Some(said) = &self.settings_error {
            unreadable.push(format!("the repository's merge settings: {said}"));
        }
        if let Some(said) = &self.policies_error {
            unreadable.push(format!("the {} branch's policies: {said}", self.branch));
        }
        unreadable
    }

    /// Whether these rules couldn't read a part of the branch's rules that `last`, an earlier
    /// reading, could.
    fn reads_less_than(&self, last: &Self) -> bool {
        let lost = |now: &Option<String>, then: &Option<String>| now.is_some() && then.is_none();
        lost(&self.rules.rules_error, &last.rules.rules_error)
            || lost(&self.rules.protection_error, &last.rules.protection_error)
            || lost(&self.settings_error, &last.settings_error)
            || lost(&self.policies_error, &last.policies_error)
    }
}

/// How GitHub merges a pull request into its base branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    const ALL: [MergeMethod; 3] = [MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase];

    /// The method GitHub names `name` (`MERGE`, `squash`, ...).
    fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|method| method.name().eq_ignore_ascii_case(name))
    }

    /// Its name, as rulesets list it.
    pub fn name(self) -> &'static str {
        match self {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        }
    }

    /// The GitHub CLI's flag for it.
    pub fn flag(self) -> &'static str {
        match self {
            MergeMethod::Merge => "--merge",
            MergeMethod::Squash => "--squash",
            MergeMethod::Rebase => "--rebase",
        }
    }
}

impl MergeRules {
    /// Whether the repository's merge settings and the base branch's rules allow `method`: the
    /// settings allow it (all, when they couldn't be read), its rulesets list it (all, when
    /// they list none), and it isn't a merge commit under required linear history.
    pub fn allows(&self, method: MergeMethod) -> bool {
        let set = self.settings.as_ref().is_none_or(|settings| match method {
            MergeMethod::Merge => settings.merge_commit,
            MergeMethod::Squash => settings.squash,
            MergeMethod::Rebase => settings.rebase,
        });
        let listed = self
            .rules
            .merge_methods
            .as_ref()
            .is_none_or(|methods| methods.iter().any(|m| m == method.name()));
        set && listed && !(method == MergeMethod::Merge && self.rules.linear_history)
    }

    /// The method the boss merges a pull request with: the repository's default when the rules
    /// allow it, else the first they allow of a merge commit, a squash and a rebase. None when
    /// they allow none.
    pub fn method(&self) -> Option<MergeMethod> {
        let default = self
            .settings
            .as_ref()
            .and_then(|settings| settings.default.as_deref())
            .and_then(MergeMethod::named);
        default
            .into_iter()
            .chain(MergeMethod::ALL)
            .find(|method| self.allows(*method))
    }

    /// The merge type the boss completes an Azure Repos pull request with: the first the
    /// branch's merge strategy policy allows of a merge (no fast-forward), a squash, a rebase
    /// and a semi-linear merge; a merge without such a policy. None when it allows none.
    pub fn azure_merge(&self) -> Option<AzureMerge> {
        AzureMerge::ALL.into_iter().find(|merge| {
            self.rules
                .merge_methods
                .as_ref()
                .is_none_or(|methods| methods.iter().any(|m| m == merge.name()))
        })
    }

    /// How the boss merges a pull request under these rules, in words for its step's card
    /// (#2496): "squash", "GitHub's merge queue", "semi-linear merge", or that they allow none.
    pub fn method_words(&self) -> String {
        if self.azure {
            return match self.azure_merge() {
                Some(merge) => merge.words().to_owned(),
                None => format!(
                    "none: the {} branch's merge type policy allows none the boss uses, so it \
                     leaves the merge to its owner",
                    self.branch
                ),
            };
        }
        if self.rules.merge_queue {
            return "GitHub's merge queue".to_owned();
        }
        match self.method() {
            Some(MergeMethod::Merge) => "merge commit".to_owned(),
            Some(MergeMethod::Squash) => "squash".to_owned(),
            Some(MergeMethod::Rebase) => "rebase".to_owned(),
            None => format!(
                "none: the repository's merge settings and the {} branch's rules allow no merge \
                 method, so the boss leaves the merge to its owner",
                self.branch
            ),
        }
    }
}

/// How Azure DevOps completes a pull request into its target branch (its merge strategy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AzureMerge {
    /// A merge commit (no fast-forward).
    NoFastForward,
    Squash,
    /// Rebase and fast-forward.
    Rebase,
    /// Rebase with a merge commit (semi-linear merge).
    RebaseMerge,
}

impl AzureMerge {
    const ALL: [AzureMerge; 4] = [
        AzureMerge::NoFastForward,
        AzureMerge::Squash,
        AzureMerge::Rebase,
        AzureMerge::RebaseMerge,
    ];

    /// Its name among a branch's merge methods (see [`BranchRules::merge_methods`]).
    pub fn name(self) -> &'static str {
        match self {
            AzureMerge::NoFastForward => "merge",
            AzureMerge::Squash => "squash",
            AzureMerge::Rebase => "rebase",
            AzureMerge::RebaseMerge => "rebase-merge",
        }
    }

    /// Its `completionOptions.mergeStrategy`, as Azure DevOps' REST API names it.
    pub fn strategy(self) -> &'static str {
        match self {
            AzureMerge::NoFastForward => "noFastForward",
            AzureMerge::Squash => "squash",
            AzureMerge::Rebase => "rebase",
            AzureMerge::RebaseMerge => "rebaseMerge",
        }
    }

    /// Its name in words, as Azure DevOps' merge types say it.
    fn words(self) -> &'static str {
        match self {
            AzureMerge::NoFastForward => "merge (no fast-forward)",
            AzureMerge::Squash => "squash",
            AzureMerge::Rebase => "rebase and fast-forward",
            AzureMerge::RebaseMerge => "semi-linear merge",
        }
    }

    /// The merge types a merge strategy policy's `settings` allow (`allowNoFastForward`,
    /// `allowSquash`, `allowRebase`, `allowRebaseMerge`); an older policy's `useSquashMerge`
    /// allows only a squash, and without either, any.
    fn allowed_by(settings: &Value) -> Vec<AzureMerge> {
        let flag = |merge: AzureMerge| match merge {
            AzureMerge::NoFastForward => "allowNoFastForward",
            AzureMerge::Squash => "allowSquash",
            AzureMerge::Rebase => "allowRebase",
            AzureMerge::RebaseMerge => "allowRebaseMerge",
        };
        let listed = Self::ALL
            .into_iter()
            .any(|merge| settings[flag(merge)].is_boolean());
        if listed {
            return Self::ALL
                .into_iter()
                .filter(|merge| settings[flag(*merge)] == true)
                .collect();
        }
        if settings["useSquashMerge"] == true {
            return vec![AzureMerge::Squash];
        }
        Self::ALL.to_vec()
    }
}

/// The trailers of commit `message`: the lines of its last paragraph, after its subject, when
/// each is a `Key: value` trailer ("Co-authored-by: ...", "AI-Model: ...", "Refs: ...").
pub fn trailers(message: &str) -> Vec<String> {
    let message = message.replace("\r\n", "\n");
    let paragraphs: Vec<&str> = message
        .trim()
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let Some(last) = paragraphs.last().filter(|_| paragraphs.len() > 1) else {
        return Vec::new();
    };
    let trailer = |line: &str| {
        line.split_once(": ").is_some_and(|(key, value)| {
            !value.trim().is_empty()
                && key.starts_with(|c: char| c.is_ascii_alphabetic())
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
    };
    let lines: Vec<&str> = last.lines().map(str::trim).collect();
    if !lines.iter().all(|line| trailer(line)) {
        return Vec::new();
    }
    lines.into_iter().map(str::to_owned).collect()
}

/// The squash commit's subject and body for pull request `number` titled `title`, whose
/// commits' messages are `messages`: its title and number; the commits' subjects, then every
/// trailer of theirs once, as the last paragraph, so a squash keeps who and what made them.
pub fn squash_message(title: &str, number: u64, messages: &[String]) -> (String, String) {
    let subject = format!("{} (#{number})", crate::runs::one_line(title.trim()));
    let mut lines: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    for message in messages {
        if let Some(first) = message.lines().map(str::trim).find(|l| !l.is_empty()) {
            lines.push(format!("* {first}"));
        }
        for trailer in trailers(message) {
            if !kept.iter().any(|k| k.eq_ignore_ascii_case(&trailer)) {
                kept.push(trailer);
            }
        }
    }
    let mut body = lines.join("\n");
    if !kept.is_empty() {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(&kept.join("\n"));
    }
    (subject, body)
}

impl CheckStart {
    /// How the check starts, after its name: ": `.github/workflows/windows.yml` runs it when
    /// the pull request has the `windows` label (add it to `pr_labels:`)".
    fn how(&self) -> String {
        let workflow = self.workflow.replace('`', "'");
        if self.labels.is_empty() {
            return format!(": `{workflow}` runs it");
        }
        let labels: Vec<String> = self
            .labels
            .iter()
            .map(|label| format!("`{}`", label.replace('`', "'")))
            .collect();
        format!(
            ": `{workflow}` runs it when the pull request has the {} label (add it to the \
             folder's `pr_labels:`)",
            labels.join(" or ")
        )
    }
}

fn count(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

/// Links to `conversations`, those GitHub gave a link.
fn links(conversations: &[&Conversation]) -> Vec<RuleLink> {
    conversations
        .iter()
        .filter_map(|c| {
            let url = c.url.as_deref().filter(|url| url.starts_with("https://"))?;
            Some(RuleLink {
                url: url.to_owned(),
                label: c.location.clone(),
            })
        })
        .take(MAX_LINKS)
        .collect()
}

/// `text` on one line, without control characters, at most 100 characters.
pub(crate) fn plain(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(100)
        .collect();
    crate::runs::one_line(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::Reply;
    use anyhow::{Result, bail};
    use async_trait::async_trait;

    /// GitHub answering a branch's rulesets, its protection and the repository's settings.
    struct Answers {
        rules: Value,
        protection: Option<Value>,
    }

    #[async_trait]
    impl Hub for Answers {
        async fn get(&self, endpoint: &str) -> Result<Value> {
            match endpoint {
                "repos/acme/app/rules/branches/main" => Ok(self.rules.clone()),
                "repos/acme/app/branches/main/protection" => match &self.protection {
                    Some(protection) => Ok(protection.clone()),
                    None => bail!("Branch not protected (HTTP 404)"),
                },
                _ => bail!("unexpected {endpoint}"),
            }
        }

        async fn graphql(&self, _query: &str, _variables: Value) -> Result<Reply> {
            Ok(Reply {
                data: json!({ "repository": {
                    "mergeCommitAllowed": false,
                    "squashMergeAllowed": true,
                    "rebaseMergeAllowed": false,
                    "viewerDefaultMergeMethod": "SQUASH",
                } }),
                errors: Vec::new(),
                retry_after: None,
            })
        }

        async fn post(&self, _endpoint: &str, _body: Value) -> Result<()> {
            bail!("no posts")
        }
    }

    fn conversation(location: &str, author: &str, declined: bool) -> Conversation {
        Conversation {
            url: Some(format!("https://github.com/acme/app/pull/1#{location}")),
            location: location.to_owned(),
            author: author.to_owned(),
            declined,
        }
    }

    #[tokio::test]
    async fn rulesets_and_protection_read_into_the_effective_merge_rules() {
        let hub = Answers {
            rules: json!([
                { "type": "pull_request", "parameters": {
                    "required_approving_review_count": 1,
                    "required_review_thread_resolution": true,
                    "allowed_merge_methods": ["squash", "rebase"],
                } },
                { "type": "pull_request", "parameters": {
                    "allowed_merge_methods": ["squash"],
                } },
                { "type": "required_status_checks", "parameters": {
                    "required_status_checks": [{ "context": "test", "integration_id": 15368 }],
                } },
                { "type": "required_signatures" },
                { "type": "required_deployments", "parameters": {
                    "required_deployment_environments": ["staging"],
                } },
                { "type": "merge_queue", "parameters": {} },
            ]),
            protection: Some(json!({
                "required_linear_history": { "enabled": true },
                "required_status_checks": { "contexts": ["lint"] },
            })),
        };
        let read = read(&hub, "acme/app", "main").await;
        let rules = &read.rules;
        assert_eq!(rules.policy.required, 1);
        assert!(rules.conversations && rules.signatures && rules.linear_history);
        assert!(rules.merge_queue);
        assert_eq!(rules.merge_methods, Some(vec!["squash".to_owned()]));
        assert_eq!(rules.deployments, ["staging"]);
        assert_eq!(
            rules.checks,
            [
                RequiredCheck {
                    name: "test".to_owned(),
                    source: CheckSource::GithubActions,
                },
                RequiredCheck {
                    name: "lint".to_owned(),
                    source: CheckSource::AnySource,
                },
            ]
        );
        assert_eq!(
            read.settings,
            Some(MergeSettings {
                merge_commit: false,
                squash: true,
                rebase: false,
                default: Some("SQUASH".to_owned()),
            })
        );
        assert!(read.unreadable().is_empty());
        let others: Vec<String> = read.others().into_iter().map(|rule| rule.text).collect();
        assert_eq!(
            others,
            [
                "needs signed commits",
                "needs a linear history (no merge commits)",
                "needs a successful deployment to `staging`",
                "needs GitHub's merge queue",
            ]
        );
    }

    /// A reading GitHub answered only in part, such as a 502 on the rulesets, doesn't replace
    /// the last full one: the step still names the rules, and reads them again on its next
    /// look. A part that couldn't be read before either, such as classic protection without
    /// admin rights, doesn't keep an older reading.
    #[test]
    fn a_reading_github_answered_only_in_part_keeps_the_last_full_one() {
        let cache = RulesCache::default();
        let full = MergeRules {
            branch: "main".to_owned(),
            rules: BranchRules {
                conversations: true,
                merge_queue: true,
                protection_error: Some("Not Found (HTTP 404)".to_owned()),
                ..BranchRules::default()
            },
            ..MergeRules::default()
        };
        assert_eq!(cache.keep("acme/app", "main", full.clone()), full);

        let mut failed = MergeRules {
            branch: "main".to_owned(),
            ..MergeRules::default()
        };
        failed.rules.rules_error = Some("HTTP 502".to_owned());
        assert_eq!(cache.keep("acme/app", "main", failed.clone()), full);
        let mut no_settings = full.clone();
        no_settings.settings_error = Some("HTTP 502".to_owned());
        assert_eq!(cache.keep("Acme/App", "main", no_settings), full);
        // Another branch has its own reading.
        assert_eq!(cache.keep("acme/app", "next", failed.clone()), failed);

        let mut changed = full.clone();
        changed.rules.merge_queue = false;
        changed.rules.protection_error = Some("Must have admin rights (HTTP 403)".to_owned());
        assert_eq!(cache.keep("acme/app", "main", changed.clone()), changed);
        assert_eq!(cache.get("acme/app", "main"), Some(changed));
    }

    /// #2522: rules an event said changed are no longer given, so they are read again, but a
    /// reading that reads less still doesn't replace them.
    #[test]
    fn rules_that_changed_are_read_again_and_a_partial_reading_still_keeps_them() {
        let cache = RulesCache::default();
        let full = MergeRules {
            branch: "main".to_owned(),
            rules: BranchRules {
                merge_queue: true,
                ..BranchRules::default()
            },
            ..MergeRules::default()
        };
        cache.keep("acme/app", "main", full.clone());
        cache.keep("acme/app", "next", full.clone());
        cache.stale("Acme/App", "main");
        assert_eq!(cache.get("acme/app", "main"), None);
        assert_eq!(cache.get("acme/app", "next"), Some(full.clone()));

        let mut failed = full.clone();
        failed.rules.rules_error = Some("HTTP 502".to_owned());
        assert_eq!(cache.keep("acme/app", "main", failed), full);
    }

    #[test]
    fn unresolved_conversations_are_named_with_links_and_declined_ones_wait_for_their_authors() {
        let rules = MergeRules {
            branch: "main".to_owned(),
            rules: BranchRules {
                conversations: true,
                ..BranchRules::default()
            },
            ..MergeRules::default()
        };
        let open = [
            conversation("src/a.rs:1", "alice", false),
            conversation("src/b.rs:2", "bob", true),
            Conversation {
                url: Some("javascript:alert(1)".to_owned()),
                ..conversation("src/c.rs:3", "carol", false)
            },
            conversation("src/d.rs:4", "Bob", true),
        ];
        let unmet = rules.conversations_unmet(&open);
        let texts: Vec<&str> = unmet.iter().map(|rule| rule.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "2 unresolved conversations",
                "bob to resolve 2 conversations"
            ]
        );
        // Only GitHub's own links are linked.
        assert_eq!(
            unmet[0].links,
            [RuleLink {
                url: "https://github.com/acme/app/pull/1#src/a.rs:1".to_owned(),
                label: "src/a.rs:1".to_owned(),
            }]
        );
        assert_eq!(unmet[1].links.len(), 2);
        // Without the rule, conversations block nothing.
        assert!(MergeRules::default().conversations_unmet(&open).is_empty());
    }

    #[test]
    fn required_checks_are_named_by_how_they_stand_and_how_one_that_never_started_starts() {
        let check = |name: &str| RequiredCheck {
            name: name.to_owned(),
            source: CheckSource::GithubActions,
        };
        let mut starts = BTreeMap::new();
        starts.insert(
            "test-windows".to_owned(),
            CheckStart {
                workflow: ".github/workflows/windows.yml".to_owned(),
                labels: vec!["windows".to_owned()],
            },
        );
        let rules = MergeRules {
            rules: BranchRules {
                checks: vec![
                    check("test"),
                    check("lint"),
                    check("ok"),
                    check("test-windows"),
                ],
                ..BranchRules::default()
            },
            starts,
            ..MergeRules::default()
        };
        let head = [
            HeadCheck {
                name: "test".to_owned(),
                state: CheckState::Pending,
            },
            HeadCheck {
                name: "lint".to_owned(),
                state: CheckState::Failed,
            },
            HeadCheck {
                name: "ok".to_owned(),
                state: CheckState::Passed,
            },
        ];
        let texts: Vec<String> = rules
            .checks_unmet(Some(&head))
            .into_iter()
            .map(|rule| rule.text)
            .collect();
        assert_eq!(
            texts,
            [
                "required check `test` is still running",
                "required check `lint` failed",
                "required check `test-windows` hasn't started: \
                 `.github/workflows/windows.yml` runs it when the pull request has the \
                 `windows` label (add it to the folder's `pr_labels:`)",
            ]
        );
        // Without the head's whole list, a check missing from it isn't said not to start.
        assert!(rules.checks_unmet(None).is_empty());
    }

    fn settings(merge_commit: bool, squash: bool, rebase: bool, default: &str) -> MergeSettings {
        MergeSettings {
            merge_commit,
            squash,
            rebase,
            default: Some(default.to_owned()),
        }
    }

    #[test]
    fn the_merge_method_is_the_default_the_rules_allow_else_the_first_they_allow() {
        let with = |settings: Option<MergeSettings>, rules: BranchRules| MergeRules {
            settings,
            rules,
            ..MergeRules::default()
        };
        // A squash-only repository squashes; its default comes first when allowed.
        let squash_only = with(
            Some(settings(false, true, false, "MERGE")),
            BranchRules::default(),
        );
        assert_eq!(squash_only.method(), Some(MergeMethod::Squash));
        let rebase_default = with(
            Some(settings(true, true, true, "REBASE")),
            BranchRules::default(),
        );
        assert_eq!(rebase_default.method(), Some(MergeMethod::Rebase));
        // Linear history rules out a merge commit, though the settings allow and default to it.
        let linear = with(
            Some(settings(true, false, true, "MERGE")),
            BranchRules {
                linear_history: true,
                ..BranchRules::default()
            },
        );
        assert_eq!(linear.method(), Some(MergeMethod::Rebase));
        // A ruleset's allowed methods narrow the settings'.
        let listed = with(
            Some(settings(true, true, true, "MERGE")),
            BranchRules {
                merge_methods: Some(vec!["squash".to_owned()]),
                ..BranchRules::default()
            },
        );
        assert_eq!(listed.method(), Some(MergeMethod::Squash));
        // Nothing both allow: no method.
        let none = with(
            Some(settings(true, false, false, "MERGE")),
            BranchRules {
                merge_methods: Some(vec!["rebase".to_owned()]),
                ..BranchRules::default()
            },
        );
        assert_eq!(none.method(), None);
        // Settings that couldn't be read allow every method: a merge commit, as before.
        assert_eq!(MergeRules::default().method(), Some(MergeMethod::Merge));
    }

    #[test]
    fn the_card_names_the_merge_method_the_queue_or_the_azure_merge_type_the_rules_leave() {
        let github = |settings: Option<MergeSettings>, rules: BranchRules| MergeRules {
            branch: "main".to_owned(),
            settings,
            rules,
            ..MergeRules::default()
        };
        let squash_only = github(
            Some(settings(false, true, false, "MERGE")),
            BranchRules::default(),
        );
        assert_eq!(squash_only.method_words(), "squash");
        assert_eq!(MergeRules::default().method_words(), "merge commit");
        // The merge queue merges it, whatever method the settings allow.
        let queued = github(
            Some(settings(false, true, false, "SQUASH")),
            BranchRules {
                merge_queue: true,
                ..BranchRules::default()
            },
        );
        assert_eq!(queued.method_words(), "GitHub's merge queue");
        let none = github(
            Some(settings(true, false, false, "MERGE")),
            BranchRules {
                linear_history: true,
                ..BranchRules::default()
            },
        );
        assert_eq!(
            none.method_words(),
            "none: the repository's merge settings and the main branch's rules allow no merge \
             method, so the boss leaves the merge to its owner"
        );
        // On Azure Repos, the merge type its policy allows, in Azure DevOps' words.
        let policy = |settings: Value| {
            azure(
                "main",
                Ok(json!([{
                    "isBlocking": true,
                    "isEnabled": true,
                    "type": { "displayName": "Require a merge strategy" },
                    "settings": settings,
                }])),
            )
        };
        assert_eq!(
            azure("main", Ok(json!([]))).method_words(),
            "merge (no fast-forward)"
        );
        assert_eq!(
            policy(json!({ "allowRebaseMerge": true })).method_words(),
            "semi-linear merge"
        );
        assert_eq!(
            policy(json!({ "allowSquash": false })).method_words(),
            "none: the main branch's merge type policy allows none the boss uses, so it leaves \
             the merge to its owner"
        );
    }

    #[test]
    fn a_squash_keeps_every_commits_trailers_once_as_its_last_paragraph() {
        let messages = [
            "Add the parser\n\nIt reads the rules.\n\nCo-authored-by: Copilot <c@example.com>\n\
             AI-Model: gpt-5\nRefs: acme/app#12"
                .to_owned(),
            "Fix CI: test\r\n\r\nCo-authored-by: Copilot <c@example.com>\r\nAI-Model: claude"
                .to_owned(),
            // A last paragraph with prose isn't trailers, nor is a lone subject.
            "Tidy up\n\nSee: the notes below, and more.\nThis line is prose".to_owned(),
            "Refs: not-a-trailer-without-a-body".to_owned(),
        ];
        let (subject, body) = squash_message("Read the\nrules", 7, &messages);
        assert_eq!(subject, "Read the rules (#7)");
        assert_eq!(
            body,
            "* Add the parser\n* Fix CI: test\n* Tidy up\n* Refs: not-a-trailer-without-a-body\n\n\
             Co-authored-by: Copilot <c@example.com>\nAI-Model: gpt-5\nRefs: acme/app#12\n\
             AI-Model: claude"
        );
        assert!(trailers("Subject only").is_empty());
    }

    #[test]
    fn azure_branch_policies_read_as_merge_rules_and_a_merge_strategy_limits_the_merge_type() {
        let config = |kind: &str, blocking: bool, settings: Value| {
            json!({
                "isBlocking": blocking,
                "isEnabled": true,
                "type": { "displayName": kind },
                "settings": settings,
            })
        };
        let rules = azure(
            "main",
            Ok(json!([
                config("Comment requirements", true, json!({})),
                config(
                    "Minimum number of reviewers",
                    true,
                    json!({ "minimumApproverCount": 2 }),
                ),
                config("Build", true, json!({ "displayName": "CI" })),
                config("Build", false, json!({ "displayName": "nightly" })),
                config(
                    "Require a merge strategy",
                    true,
                    json!({ "allowNoFastForward": false, "allowSquash": true, "allowRebase": true }),
                ),
            ])),
        );
        assert!(rules.conversations());
        assert_eq!(rules.rules.policy.required, 2);
        let checks: Vec<&str> = rules.rules.checks.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(checks, vec!["Build (CI)"]);
        assert_eq!(rules.azure_merge(), Some(AzureMerge::Squash));
        // An older policy's squash-only setting; an optional one limits nothing.
        let squash_only = azure(
            "main",
            Ok(json!([config(
                "Require a merge strategy",
                true,
                json!({ "useSquashMerge": true }),
            )])),
        );
        assert_eq!(squash_only.azure_merge(), Some(AzureMerge::Squash));
        let optional = azure(
            "main",
            Ok(json!([config(
                "Require a merge strategy",
                false,
                json!({ "useSquashMerge": true }),
            )])),
        );
        assert_eq!(optional.azure_merge(), Some(AzureMerge::NoFastForward));
        // None allowed: no merge type, so no merge.
        let none = azure(
            "main",
            Ok(json!([config(
                "Require a merge strategy",
                true,
                json!({ "allowNoFastForward": false, "allowSquash": false }),
            )])),
        );
        assert_eq!(none.azure_merge(), None);
        // Policies that couldn't be read are noted, and limit nothing.
        let unread = azure("main", Err(anyhow::anyhow!("TF400813: not authorized")));
        assert_eq!(unread.azure_merge(), Some(AzureMerge::NoFastForward));
        assert!(
            unread
                .unreadable()
                .iter()
                .any(|why| why.contains("the main branch's policies") && why.contains("TF400813")),
            "{:?}",
            unread.unreadable()
        );
    }
}
